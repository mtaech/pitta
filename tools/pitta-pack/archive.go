package main

import (
	"archive/zip"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"time"
)

const (
	PluginPackageExt = ".pp"
	PluginBundleExt  = ".ppb"
)

var uncompressedSuffixes = map[string]bool{
	".onnx":        true,
	".data":        true,
	".npy":         true,
	".npz":         true,
	".bin":         true,
	".safetensors": true,
	".pt":          true,
	".pth":         true,
}

var ignoredFilenames = map[string]bool{
	".DS_Store":   true,
	"Thumbs.db":   true,
	"desktop.ini": true,
}

var ignoredRootFiles = map[string]bool{
	"plugin.toml":         true,
	"Cargo.toml":          true,
	"Cargo.lock":          true,
	ProcessTemplateFile:   true,
}

var ignoredSuffixes = []string{".pyc", ".pyo", ".pyd", PluginPackageExt, PluginBundleExt}

// PayloadFile maps a concrete filesystem file to its forward-slash archive-relative path.
type PayloadFile struct {
	AbsPath  string
	RelPosix string
}

// FileEntry represents one `[[files]]` integrity record inside plugin.toml.
type FileEntry struct {
	Path      string
	SizeBytes int64
	SHA256    string
}

// ArchiveResult summarizes the written .pp archive and its computed [[files]] entries.
type ArchiveResult struct {
	SizeBytes int64
	SHA256    string
	Files     []FileEntry
}

// SHA256File streams a file to compute its byte size and lowercase hex SHA-256 digest.
func SHA256File(filePath string) (int64, string, error) {
	f, err := os.Open(filePath)
	if err != nil {
		return 0, "", err
	}
	defer f.Close()

	h := sha256.New()
	n, err := io.CopyBuffer(h, f, make([]byte, 1024*1024))
	if err != nil {
		return 0, "", err
	}
	return n, hex.EncodeToString(h.Sum(nil)), nil
}

// SHA256Bytes returns the lowercase hex SHA-256 digest of a byte slice.
func SHA256Bytes(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

// CompressionForPath chooses ZIP_STORED for ML weights/arrays and ZIP_DEFLATED for other files.
func CompressionForPath(relPosix string) uint16 {
	ext := strings.ToLower(path.Ext(relPosix))
	if uncompressedSuffixes[ext] {
		return zip.Store
	}
	return zip.Deflate
}

// IsIgnoredPayloadRel applies Pitta's unified payload exclusion filter for --pack-dir and staging.
func IsIgnoredPayloadRel(relPosix string, excludeBinDir bool) bool {
	if relPosix == "" || relPosix == "." {
		return true
	}
	parts := strings.Split(relPosix, "/")
	for _, part := range parts {
		if ignoredFilenames[part] || part == "__pycache__" || strings.HasPrefix(part, ".git") {
			return true
		}
	}
	if parts[0] == "src" || parts[0] == "target" {
		return true
	}
	if excludeBinDir && parts[0] == "bin" {
		return true
	}
	if ignoredRootFiles[relPosix] {
		return true
	}
	lowerName := strings.ToLower(parts[len(parts)-1])
	for _, sfx := range ignoredSuffixes {
		if strings.HasSuffix(lowerName, sfx) {
			return true
		}
	}
	return false
}

// CollectPluginPayloadFiles enumerates non-ignored files inside pluginDir sorted by RelPosix.
func CollectPluginPayloadFiles(pluginDir string) ([]PayloadFile, error) {
	var out []PayloadFile
	err := filepath.WalkDir(pluginDir, func(abs string, d fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if d.IsDir() {
			if abs != pluginDir {
				name := d.Name()
				if name == "__pycache__" || name == "src" || name == "target" || strings.HasPrefix(name, ".git") {
					return filepath.SkipDir
				}
			}
			return nil
		}
		if d.Type()&fs.ModeSymlink != 0 {
			info, err := os.Stat(abs)
			if err != nil || info.IsDir() {
				return err
			}
		} else if !d.Type().IsRegular() {
			return nil
		}

		relOS, err := filepath.Rel(pluginDir, abs)
		if err != nil {
			return err
		}
		relPosix := filepath.ToSlash(relOS)
		if IsIgnoredPayloadRel(relPosix, false) {
			return nil
		}
		if strings.HasPrefix(relPosix, "/") {
			return fmt.Errorf("unsafe relative path in plugin dir: %s", relPosix)
		}
		for _, seg := range strings.Split(relPosix, "/") {
			if seg == ".." {
				return fmt.Errorf("unsafe relative path in plugin dir: %s", relPosix)
			}
		}
		out = append(out, PayloadFile{AbsPath: abs, RelPosix: relPosix})
		return nil
	})
	if err != nil {
		return nil, err
	}
	sort.Slice(out, func(i, j int) bool {
		return out[i].RelPosix < out[j].RelPosix
	})
	return out, nil
}

// BuildFilesEntries computes size_bytes & sha256 for every payload file.
func BuildFilesEntries(files []PayloadFile) ([]FileEntry, []map[string]any, error) {
	entries := make([]FileEntry, 0, len(files))
	maps := make([]map[string]any, 0, len(files))
	for _, f := range files {
		sz, digest, err := SHA256File(f.AbsPath)
		if err != nil {
			return nil, nil, err
		}
		entries = append(entries, FileEntry{
			Path:      f.RelPosix,
			SizeBytes: sz,
			SHA256:    digest,
		})
		maps = append(maps, map[string]any{
			"path":       f.RelPosix,
			"size_bytes": sz,
			"sha256":     digest,
		})
	}
	return entries, maps, nil
}

func manifestProcessCommandRel(manifest map[string]any) string {
	proc, ok := manifest["process"].(map[string]any)
	if !ok {
		return ""
	}
	cmd, ok := proc["command"].(string)
	if !ok {
		return ""
	}
	norm := strings.ReplaceAll(strings.TrimSpace(cmd), "\\", "/")
	for strings.HasPrefix(norm, "./") {
		norm = norm[2:]
	}
	return norm
}

func copyFileWithMode(srcPath string, dstPath string) error {
	if err := os.MkdirAll(filepath.Dir(dstPath), 0o755); err != nil {
		return err
	}
	info, err := os.Stat(srcPath)
	if err != nil {
		return err
	}
	in, err := os.Open(srcPath)
	if err != nil {
		return err
	}
	defer in.Close()

	mode := info.Mode().Perm()
	if mode == 0 {
		mode = 0o644
	}
	out, err := os.OpenFile(dstPath, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, mode)
	if err != nil {
		return err
	}
	if _, err := io.CopyBuffer(out, in, make([]byte, 1024*1024)); err != nil {
		_ = out.Close()
		return err
	}
	if err := out.Close(); err != nil {
		return err
	}
	if runtime.GOOS != "windows" {
		_ = os.Chmod(dstPath, mode)
	}
	return nil
}

// WritePluginArchive atomically writes a .pp ZIP archive containing plugin.toml + payload files.
func WritePluginArchive(
	archivePath string,
	manifest map[string]any,
	payloadFiles []PayloadFile,
) (ArchiveResult, error) {
	fileEntries, fileMaps, err := BuildFilesEntries(payloadFiles)
	if err != nil {
		return ArchiveResult{}, err
	}
	updatedManifest := DeepCopyMap(manifest)
	updatedManifest["files"] = fileMaps
	if err := ValidateManifest(updatedManifest); err != nil {
		return ArchiveResult{}, err
	}

	processCmdRel := manifestProcessCommandRel(updatedManifest)
	tomlText, err := DumpTOML(updatedManifest)
	if err != nil {
		return ArchiveResult{}, err
	}

	if err := os.MkdirAll(filepath.Dir(archivePath), 0o755); err != nil {
		return ArchiveResult{}, err
	}
	tmpPath := strings.TrimSuffix(archivePath, filepath.Ext(archivePath)) + PluginPackageExt + ".tmp"
	_ = os.Remove(tmpPath)

	f, err := os.OpenFile(tmpPath, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o644)
	if err != nil {
		return ArchiveResult{}, err
	}
	success := false
	defer func() {
		if !success {
			_ = f.Close()
			_ = os.Remove(tmpPath)
		}
	}()

	zw := zip.NewWriter(f)
	now := time.Now()

	tomlHdr := &zip.FileHeader{
		Name:     "plugin.toml",
		Method:   zip.Deflate,
		Modified: now,
	}
	tomlHdr.SetMode(0o644)
	w, err := zw.CreateHeader(tomlHdr)
	if err != nil {
		return ArchiveResult{}, err
	}
	if _, err := io.WriteString(w, tomlText); err != nil {
		return ArchiveResult{}, err
	}

	buf := make([]byte, 1024*1024)
	for _, pf := range payloadFiles {
		st, err := os.Stat(pf.AbsPath)
		if err != nil {
			return ArchiveResult{}, err
		}
		isExec := strings.HasPrefix(pf.RelPosix, "bin/") ||
			(processCmdRel != "" && pf.RelPosix == processCmdRel) ||
			(runtime.GOOS != "windows" && (st.Mode()&0o111 != 0))
		var perm fs.FileMode = 0o644
		if isExec {
			perm = 0o755
		}
		hdr := &zip.FileHeader{
			Name:     pf.RelPosix,
			Method:   CompressionForPath(pf.RelPosix),
			Modified: st.ModTime(),
		}
		hdr.SetMode(perm)
		ew, err := zw.CreateHeader(hdr)
		if err != nil {
			return ArchiveResult{}, err
		}
		src, err := os.Open(pf.AbsPath)
		if err != nil {
			return ArchiveResult{}, err
		}
		_, copyErr := io.CopyBuffer(ew, src, buf)
		_ = src.Close()
		if copyErr != nil {
			return ArchiveResult{}, copyErr
		}
	}

	if err := zw.Close(); err != nil {
		return ArchiveResult{}, err
	}
	if err := f.Close(); err != nil {
		return ArchiveResult{}, err
	}
	if err := os.Rename(tmpPath, archivePath); err != nil {
		return ArchiveResult{}, err
	}
	success = true

	sz, digest, err := SHA256File(archivePath)
	if err != nil {
		return ArchiveResult{}, err
	}
	return ArchiveResult{
		SizeBytes: sz,
		SHA256:    digest,
		Files:     fileEntries,
	}, nil
}
