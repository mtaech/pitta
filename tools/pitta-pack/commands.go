package main

import (
	"archive/zip"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

type PackDirOptions struct {
	PluginDir         string
	OutDir            string
	WriteManifest     bool
	ToolsPluginBinary string
	VisionPluginBinary string
	PluginBinaries    map[string]string
}

type PackOfficialOptions struct {
	ModelsDir          string
	TaxonDir           string
	OutDir             string
	Mirrors            []string
	AllowMissing       bool
	ExternalPluginsDir string
	TemplatesDir       string
	VisionPluginBinary string
	ToolsPluginBinary  string
	PluginBinaries     map[string]string
}

type StageOptions struct {
	Profile            string
	ModelsDir          string
	TaxonDir           string
	OutPluginsDir      string
	AllowMissing       bool
	ExternalPluginsDir string
	TemplatesDir       string
	VisionPluginBinary string
	ToolsPluginBinary  string
	PluginBinaries     map[string]string
}

type PackBundleOptions struct {
	OutPath       string
	BundleID      string
	BundleName    string
	BundleVersion string
	BundleSummary string
	PluginPPs     []string
}

type InitOptions struct {
	Dir      string
	PluginID string
	Name     string
	Version  string
	Category string
	Force    bool
}

func fileEntryMaps(entries []FileEntry) []map[string]any {
	out := make([]map[string]any, 0, len(entries))
	for _, e := range entries {
		out = append(out, map[string]any{
			"path":       e.Path,
			"size_bytes": e.SizeBytes,
			"sha256":     e.SHA256,
		})
	}
	return out
}

// PackDir packages a plugin directory into <out_dir>/<id>-<version>.pp.
func PackDir(opts PackDirOptions) (string, error) {
	manifestPath := filepath.Join(opts.PluginDir, "plugin.toml")
	rawBytes, err := os.ReadFile(manifestPath)
	if err != nil {
		return "", fmt.Errorf("missing plugin.toml in %s: %w", opts.PluginDir, err)
	}
	manifest, err := DecodeManifestBytes(rawBytes)
	if err != nil {
		return "", fmt.Errorf("parse %s: %w", manifestPath, err)
	}
	if err := ValidateManifest(manifest); err != nil {
		return "", err
	}

	pluginID := manifest["id"].(string)
	version := manifest["version"].(string)
	sourcePayloadFiles, err := CollectPluginPayloadFiles(opts.PluginDir)
	if err != nil {
		return "", err
	}
	bundled, hasBundled, err := ResolveProcessBinaryForDir(
		opts.PluginDir,
		manifest,
		opts.ToolsPluginBinary,
		opts.VisionPluginBinary,
		opts.PluginBinaries,
	)
	if err != nil {
		return "", err
	}

	archiveManifest := DeepCopyMap(manifest)
	archivePayloadFiles := append([]PayloadFile(nil), sourcePayloadFiles...)
	if hasBundled {
		archivePayloadFiles = append(archivePayloadFiles, bundled)
		proc, ok := archiveManifest["process"].(map[string]any)
		if !ok {
			proc = make(map[string]any)
			archiveManifest["process"] = proc
		}
		proc["command"] = bundled.RelPosix
	}

	archiveName := fmt.Sprintf("%s-%s%s", pluginID, version, PluginPackageExt)
	archivePath := filepath.Join(opts.OutDir, archiveName)
	res, err := WritePluginArchive(archivePath, archiveManifest, archivePayloadFiles)
	if err != nil {
		return "", err
	}

	if opts.WriteManifest {
		_, srcFileMaps, err := BuildFilesEntries(sourcePayloadFiles)
		if err != nil {
			return "", err
		}
		updatedManifest := DeepCopyMap(manifest)
		updatedManifest["files"] = srcFileMaps
		tomlText, err := DumpTOML(updatedManifest)
		if err != nil {
			return "", err
		}
		if err := os.WriteFile(manifestPath, []byte(tomlText), 0o644); err != nil {
			return "", err
		}
	}

	fmt.Printf("Packed %s (%d bytes, %d files, sha256=%s...)\n", archivePath, res.SizeBytes, len(res.Files), res.SHA256[:12])
	return archivePath, nil
}

// PackOfficial packages the official AI model/taxon plugins and generates registry.json.
func PackOfficial(opts PackOfficialOptions) (string, error) {
	if err := validateVisionPluginBinary(opts.VisionPluginBinary); err != nil {
		return "", err
	}
	if err := os.MkdirAll(opts.OutDir, 0o755); err != nil {
		return "", err
	}
	specs, err := BuildOfficialSpecs(opts.TemplatesDir, opts.VisionPluginBinary)
	if err != nil {
		return "", err
	}

	type packedRecord struct {
		sizeBytes      int64
		estimatedRamMb int64
	}
	packedRecords := make(map[string]packedRecord)
	pluginEntries := make([]map[string]any, 0, len(specs))

	for _, spec := range specs {
		payloadFiles, missing, err := ResolveSpecAssets(
			spec,
			opts.ModelsDir,
			opts.TaxonDir,
			opts.ExternalPluginsDir,
			opts.TemplatesDir,
			opts.VisionPluginBinary,
			opts.ToolsPluginBinary,
			opts.PluginBinaries,
		)
		if err != nil {
			return "", err
		}
		if len(missing) > 0 {
			msg := fmt.Sprintf("missing assets for %s: %s", spec.PluginID, strings.Join(missing, ", "))
			if opts.AllowMissing || spec.OptionalInPackOfficial {
				fmt.Fprintf(os.Stderr, "Warning: %s (skipped)\n", msg)
				continue
			}
			return "", fmt.Errorf("%s", msg)
		}

		manifest := DeepCopyMap(spec.ManifestTemplate)
		if spec.BinaryStem != "" && opts.PluginBinaries != nil {
			cand := opts.PluginBinaries[spec.BinaryStem]
			if cand == "" {
				cand = opts.PluginBinaries[spec.PluginID]
			}
			if cand != "" {
				proc, ok := manifest["process"].(map[string]any)
				if !ok {
					proc = make(map[string]any)
					manifest["process"] = proc
				}
				proc["command"] = PluginBinaryRel(spec.BinaryStem, cand)
			}
		}
		version := manifest["version"].(string)
		archiveName := fmt.Sprintf("%s-%s%s", spec.PluginID, version, PluginPackageExt)
		archivePath := filepath.Join(opts.OutDir, archiveName)
		res, err := WritePluginArchive(archivePath, manifest, payloadFiles)
		if err != nil {
			return "", err
		}
		fmt.Printf("Packed official %s (%d bytes, sha256=%s...)\n", archivePath, res.SizeBytes, res.SHA256[:12])

		deps, _ := manifest["dependencies"].(map[string]any)
		releaseFiles := make([]map[string]any, 0, len(res.Files))
		for _, fe := range res.Files {
			releaseFiles = append(releaseFiles, map[string]any{
				"path":      fe.Path,
				"sizeBytes": fe.SizeBytes,
				"sha256":    fe.SHA256,
			})
		}

		targets := any([]string{"desktop"})
		if t, ok := manifest["targets"]; ok && t != nil {
			targets = t
		}
		requires := any([]string{})
		recommends := any([]string{})
		enhances := any([]string{})
		if deps != nil {
			if r, ok := deps["requires"]; ok && r != nil {
				requires = r
			}
			if r, ok := deps["recommends"]; ok && r != nil {
				recommends = r
			}
			if e, ok := deps["enhances"]; ok && e != nil {
				enhances = e
			}
		}

		releaseObj := map[string]any{
			"version":      version,
			"pittaVersion": manifest["pitta_version"],
			"targets":      targets,
			"archive":      archiveName,
			"sizeBytes":    res.SizeBytes,
			"sha256":       res.SHA256,
			"files":        releaseFiles,
			"requires":     requires,
			"recommends":   recommends,
			"enhances":     enhances,
		}
		if opset, ok := manifest["onnx_opset"]; ok && opset != nil {
			releaseObj["onnxOpset"] = opset
		}

		vendor := "Pitta Official"
		if v, ok := manifest["vendor"].(string); ok && v != "" {
			vendor = v
		}
		summary, _ := manifest["summary"].(string)
		ramMb, _ := toInt64(manifest["estimated_ram_mb"])

		pluginEntries = append(pluginEntries, map[string]any{
			"id":             spec.PluginID,
			"name":           manifest["name"],
			"summary":        summary,
			"category":       manifest["category"],
			"vendor":         vendor,
			"targets":        targets,
			"license":        manifest["license"],
			"commercialOk":   manifest["commercial_ok"],
			"estimatedRamMb": ramMb,
			"releases":       []map[string]any{releaseObj},
		})
		packedRecords[spec.PluginID] = packedRecord{
			sizeBytes:      res.SizeBytes,
			estimatedRamMb: ramMb,
		}
	}

	bundleDefs := []struct {
		id      string
		name    string
		summary string
		plugins []string
	}{
		{
			id:      "bundle.birding",
			name:    "观鸟专精套装",
			summary: "高召回鸟类检测与 10,480 种鸟类精认",
			plugins: []string{"pitta.detector.bird", "pitta.classifier.birdtrace", "pitta.recognition.workbench"},
		},
		{
			id:      "bundle.all-species",
			name:    "自然博物全物种套装",
			summary: "8.69 万类动植物真菌识别与语义搜图",
			plugins: []string{"pitta.detector.general", "pitta.classifier.bioclip25", "pitta.recognition.workbench"},
		},
		{
			id:      "bundle.full-synergy",
			name:    "全能协同套装",
			summary: "鸟类精认 + BioCLIP 交叉核验 + 全物种识别 + 语义搜图",
			plugins: []string{"pitta.detector.bird", "pitta.classifier.birdtrace", "pitta.detector.general", "pitta.classifier.bioclip25", "pitta.recognition.workbench"},
		},
	}

	bundles := make([]map[string]any, 0, len(bundleDefs))
	for _, bdef := range bundleDefs {
		var totalBytes, ramMb int64
		for _, pid := range bdef.plugins {
			if rec, ok := packedRecords[pid]; ok {
				totalBytes += rec.sizeBytes
				ramMb += rec.estimatedRamMb
			}
		}
		bundles = append(bundles, map[string]any{
			"id":             bdef.id,
			"name":           bdef.name,
			"summary":        bdef.summary,
			"plugins":        bdef.plugins,
			"totalBytes":     totalBytes,
			"estimatedRamMb": ramMb,
		})
	}

	mirrors := opts.Mirrors
	if len(mirrors) == 0 {
		mirrors = append([]string(nil), DefaultMirrors...)
	}
	registry := map[string]any{
		"schema":    1,
		"updatedAt": time.Now().Format("2006-01-02"),
		"mirrors":   mirrors,
		"bundles":   bundles,
		"plugins":   pluginEntries,
	}

	registryBytes, err := json.MarshalIndent(registry, "", "  ")
	if err != nil {
		return "", err
	}
	registryBytes = append(registryBytes, '\n')
	registryPath := filepath.Join(opts.OutDir, "registry.json")
	if err := os.WriteFile(registryPath, registryBytes, 0o644); err != nil {
		return "", err
	}
	fmt.Printf("Wrote %s (%d plugins, %d bundles)\n", registryPath, len(pluginEntries), len(bundles))
	return registryPath, nil
}

// StagePreinstalled stages preinstalled plugins/<id>/ directories for core|bird|full release profiles.
func StagePreinstalled(opts StageOptions) ([]string, error) {
	if err := os.MkdirAll(opts.OutPluginsDir, 0o755); err != nil {
		return nil, err
	}
	validProfile := false
	for _, p := range AllProfiles {
		if opts.Profile == p {
			validProfile = true
			break
		}
	}
	if !validProfile {
		return nil, fmt.Errorf("unsupported profile %q (expected core, bird, or full)", opts.Profile)
	}
	if opts.Profile != "core" && (opts.ModelsDir == "" || opts.TaxonDir == "") {
		return nil, fmt.Errorf("profile %q requires --models-dir and --taxon-dir", opts.Profile)
	}

	offSpecs, err := BuildOfficialSpecs(opts.TemplatesDir, opts.VisionPluginBinary)
	if err != nil {
		return nil, err
	}
	bizSpecs, err := BuildBusinessSpecs(opts.TemplatesDir)
	if err != nil {
		return nil, err
	}
	specs := append(offSpecs, bizSpecs...)

	needsVision := false
	needsTools := false
	neededStemsMap := make(map[string]bool)
	for _, spec := range specs {
		if !spec.HasProfile(opts.Profile) {
			continue
		}
		if spec.NeedsVisionBinary {
			needsVision = true
		}
		if spec.NeedsToolsBinary {
			needsTools = true
		}
		if spec.BinaryStem != "" {
			neededStemsMap[spec.BinaryStem] = true
		}
	}

	if needsVision && opts.VisionPluginBinary == "" {
		return nil, fmt.Errorf("missing vision plugin binary required by preinstalled process plugins")
	}
	if needsTools && opts.ToolsPluginBinary == "" {
		return nil, fmt.Errorf("missing tools plugin binary required by preinstalled process plugins")
	}
	if err := validateVisionPluginBinary(opts.VisionPluginBinary); err != nil {
		return nil, err
	}
	if opts.ToolsPluginBinary != "" && !isRegularOrSymlinkFile(opts.ToolsPluginBinary) {
		return nil, fmt.Errorf("tools plugin binary not found: %s", opts.ToolsPluginBinary)
	}

	neededStems := make([]string, 0, len(neededStemsMap))
	for s := range neededStemsMap {
		neededStems = append(neededStems, s)
	}
	sort.Strings(neededStems)
	for _, stem := range neededStems {
		cand := opts.PluginBinaries[stem]
		if cand == "" || !isRegularOrSymlinkFile(cand) {
			return nil, fmt.Errorf("plugin binary for %s not found: %q (pass --plugin-binaries-dir or --plugin-binary %s=PATH)", stem, cand, stem)
		}
	}

	modelsDir := opts.ModelsDir
	if modelsDir == "" {
		modelsDir = "."
	}
	taxonDir := opts.TaxonDir
	if taxonDir == "" {
		taxonDir = "."
	}

	var stagedDirs []string
	for _, spec := range specs {
		if !spec.HasProfile(opts.Profile) {
			continue
		}
		payloadFiles, missing, err := ResolveSpecAssets(
			spec,
			modelsDir,
			taxonDir,
			opts.ExternalPluginsDir,
			opts.TemplatesDir,
			opts.VisionPluginBinary,
			opts.ToolsPluginBinary,
			opts.PluginBinaries,
		)
		if err != nil {
			return nil, err
		}
		if len(missing) > 0 {
			msg := fmt.Sprintf("missing assets for preinstalled plugin %s: %s", spec.PluginID, strings.Join(missing, ", "))
			if opts.AllowMissing {
				fmt.Fprintf(os.Stderr, "Warning: %s (skipped)\n", msg)
				continue
			}
			return nil, fmt.Errorf("%s", msg)
		}

		pluginDst := filepath.Join(opts.OutPluginsDir, spec.PluginID)
		if err := os.RemoveAll(pluginDst); err != nil {
			return nil, err
		}
		if err := os.MkdirAll(pluginDst, 0o755); err != nil {
			return nil, err
		}

		copied := make([]PayloadFile, 0, len(payloadFiles))
		for _, pf := range payloadFiles {
			dstPath := filepath.Join(pluginDst, filepath.FromSlash(pf.RelPosix))
			if err := copyFileWithMode(pf.AbsPath, dstPath); err != nil {
				return nil, err
			}
			copied = append(copied, PayloadFile{AbsPath: dstPath, RelPosix: pf.RelPosix})
		}

		manifest := DeepCopyMap(spec.ManifestTemplate)
		ensureProcessCmd := func(rel string) {
			proc, ok := manifest["process"].(map[string]any)
			if !ok {
				proc = make(map[string]any)
				manifest["process"] = proc
			}
			proc["command"] = rel
		}

		if spec.NeedsVisionBinary {
			rel := ResolveVisionBinaryRel(opts.VisionPluginBinary)
			if err := ensureUnixExecutable(filepath.Join(pluginDst, filepath.FromSlash(rel))); err != nil {
				return nil, err
			}
			ensureProcessCmd(rel)
		}
		if spec.NeedsToolsBinary {
			rel := ResolveToolsBinaryRel(opts.ToolsPluginBinary)
			if err := ensureUnixExecutable(filepath.Join(pluginDst, filepath.FromSlash(rel))); err != nil {
				return nil, err
			}
			ensureProcessCmd(rel)
		}
		if spec.BinaryStem != "" {
			cand := opts.PluginBinaries[spec.BinaryStem]
			if cand == "" {
				cand = opts.PluginBinaries[spec.PluginID]
			}
			rel := PluginBinaryRel(spec.BinaryStem, cand)
			if err := ensureUnixExecutable(filepath.Join(pluginDst, filepath.FromSlash(rel))); err != nil {
				return nil, err
			}
			ensureProcessCmd(rel)
		}

		_, fileMaps, err := BuildFilesEntries(copied)
		if err != nil {
			return nil, err
		}
		manifest["files"] = fileMaps
		if err := ValidateManifest(manifest); err != nil {
			return nil, err
		}
		tomlText, err := DumpTOML(manifest)
		if err != nil {
			return nil, err
		}
		if err := os.WriteFile(filepath.Join(pluginDst, "plugin.toml"), []byte(tomlText), 0o644); err != nil {
			return nil, err
		}
		stagedDirs = append(stagedDirs, pluginDst)
		fmt.Printf("Staged preinstalled plugin: %s (%d files)\n", pluginDst, len(copied))
	}
	return stagedDirs, nil
}

// PackBundle packages multiple .pp archives and a ppb.toml manifest into one .ppb archive.
func PackBundle(opts PackBundleOptions) (string, error) {
	if len(opts.PluginPPs) == 0 {
		return "", fmt.Errorf("bundle requires at least one --plugin-pp")
	}
	if strings.TrimSpace(opts.BundleID) == "" || strings.TrimSpace(opts.BundleName) == "" || strings.TrimSpace(opts.BundleVersion) == "" {
		return "", fmt.Errorf("bundle requires --bundle-id, --bundle-name and --bundle-version")
	}
	type memberInfo struct {
		ppPath   string
		relPosix string
		pluginID string
	}
	members := make([]memberInfo, 0, len(opts.PluginPPs))
	pluginIDs := make([]string, 0, len(opts.PluginPPs))
	for _, pp := range opts.PluginPPs {
		if !isRegularOrSymlinkFile(pp) {
			return "", fmt.Errorf("plugin archive not found: %s", pp)
		}
		if !strings.EqualFold(filepath.Ext(pp), PluginPackageExt) {
			return "", fmt.Errorf("not a .pp plugin archive: %s", pp)
		}
		zr, err := zip.OpenReader(pp)
		if err != nil {
			return "", fmt.Errorf("open %s: %w", pp, err)
		}
		tomlBytes, err := readZipFileBytes(&zr.Reader, "plugin.toml")
		_ = zr.Close()
		if err != nil {
			return "", fmt.Errorf("%s missing plugin.toml: %w", pp, err)
		}
		m, err := DecodeManifestBytes(tomlBytes)
		if err != nil {
			return "", fmt.Errorf("%s invalid plugin.toml: %w", pp, err)
		}
		pid, err := ValidatePluginID(m["id"])
		if err != nil {
			return "", err
		}
		members = append(members, memberInfo{
			ppPath:   pp,
			relPosix: "plugins/" + filepath.Base(pp),
			pluginID: pid,
		})
		pluginIDs = append(pluginIDs, pid)
	}

	doc := map[string]any{
		"schema":  1,
		"id":      opts.BundleID,
		"name":    opts.BundleName,
		"version": opts.BundleVersion,
		"plugins": pluginIDs,
	}
	if strings.TrimSpace(opts.BundleSummary) != "" {
		doc["summary"] = opts.BundleSummary
	}
	ppbToml, err := DumpTOML(doc)
	if err != nil {
		return "", err
	}

	if err := os.MkdirAll(filepath.Dir(opts.OutPath), 0o755); err != nil {
		return "", err
	}
	tmpPath := strings.TrimSuffix(opts.OutPath, filepath.Ext(opts.OutPath)) + PluginBundleExt + ".tmp"
	_ = os.Remove(tmpPath)

	f, err := os.OpenFile(tmpPath, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o644)
	if err != nil {
		return "", err
	}
	ok := false
	defer func() {
		if !ok {
			_ = f.Close()
			_ = os.Remove(tmpPath)
		}
	}()

	zw := zip.NewWriter(f)
	hdr := &zip.FileHeader{Name: "ppb.toml", Method: zip.Deflate, Modified: time.Now()}
	hdr.SetMode(0o644)
	w, err := zw.CreateHeader(hdr)
	if err != nil {
		return "", err
	}
	if _, err := io.WriteString(w, ppbToml); err != nil {
		return "", err
	}

	buf := make([]byte, 1024*1024)
	for _, mem := range members {
		st, err := os.Stat(mem.ppPath)
		if err != nil {
			return "", err
		}
		mh := &zip.FileHeader{Name: mem.relPosix, Method: zip.Store, Modified: st.ModTime()}
		mh.SetMode(0o644)
		mw, err := zw.CreateHeader(mh)
		if err != nil {
			return "", err
		}
		src, err := os.Open(mem.ppPath)
		if err != nil {
			return "", err
		}
		_, copyErr := io.CopyBuffer(mw, src, buf)
		_ = src.Close()
		if copyErr != nil {
			return "", copyErr
		}
	}

	if err := zw.Close(); err != nil {
		return "", err
	}
	if err := f.Close(); err != nil {
		return "", err
	}
	if err := os.Rename(tmpPath, opts.OutPath); err != nil {
		return "", err
	}
	ok = true

	sz, digest, err := SHA256File(opts.OutPath)
	if err != nil {
		return "", err
	}
	fmt.Printf("Packed bundle %s (%d bytes, %d plugins, sha256=%s...)\n", opts.OutPath, sz, len(members), digest[:12])
	return opts.OutPath, nil
}

func readZipFileBytes(zr *zip.Reader, name string) ([]byte, error) {
	for _, f := range zr.File {
		if f.Name == name {
			rc, err := f.Open()
			if err != nil {
				return nil, err
			}
			defer rc.Close()
			return io.ReadAll(rc)
		}
	}
	return nil, os.ErrNotExist
}

func validateRelArchivePath(p string) error {
	if p == "" || strings.HasPrefix(p, "/") || strings.Contains(p, "\\") {
		return fmt.Errorf("unsafe archive path %q", p)
	}
	for _, seg := range strings.Split(p, "/") {
		if seg == ".." || seg == "" {
			return fmt.Errorf("unsafe archive path %q", p)
		}
	}
	return nil
}

func verifyPluginZipReader(zr *zip.Reader, label string) error {
	fileIdx := make(map[string]*zip.File, len(zr.File))
	for _, zf := range zr.File {
		if zf.FileInfo().IsDir() {
			continue
		}
		if err := validateRelArchivePath(zf.Name); err != nil {
			return fmt.Errorf("%s: %w", label, err)
		}
		fileIdx[zf.Name] = zf
	}
	tomlBytes, err := readZipFileBytes(zr, "plugin.toml")
	if err != nil {
		return fmt.Errorf("%s missing plugin.toml: %w", label, err)
	}
	manifest, err := DecodeManifestBytes(tomlBytes)
	if err != nil {
		return fmt.Errorf("%s invalid plugin.toml: %w", label, err)
	}
	if err := ValidateManifest(manifest); err != nil {
		return fmt.Errorf("%s: %w", label, err)
	}
	files, _ := toMapSlice(manifest["files"])
	for idx, entry := range files {
		relPath, _ := entry["path"].(string)
		if err := validateRelArchivePath(relPath); err != nil {
			return fmt.Errorf("%s files[%d]: %w", label, idx, err)
		}
		expSize, hasSz := toInt64(entry["size_bytes"])
		expSha, _ := entry["sha256"].(string)
		zf, ok := fileIdx[relPath]
		if !ok {
			return fmt.Errorf("%s files[%d] missing entry %q in archive", label, idx, relPath)
		}
		rc, err := zf.Open()
		if err != nil {
			return fmt.Errorf("%s open %q: %w", label, relPath, err)
		}
		data, readErr := io.ReadAll(rc)
		_ = rc.Close()
		if readErr != nil {
			return fmt.Errorf("%s read %q: %w", label, relPath, readErr)
		}
		if hasSz && int64(len(data)) != expSize {
			return fmt.Errorf("%s %q size mismatch: manifest=%d actual=%d", label, relPath, expSize, len(data))
		}
		if expSha != "" {
			actualSha := SHA256Bytes(data)
			if actualSha != expSha {
				return fmt.Errorf("%s %q sha256 mismatch: manifest=%s actual=%s", label, relPath, expSha, actualSha)
			}
		}
	}
	return nil
}

// VerifyTarget validates a .pp archive, .ppb bundle, or plugin directory including all [[files]] SHA-256 digests.
func VerifyTarget(targetPath string) error {
	return VerifyTargetWithOptions(targetPath, VerifyOptions{})
}

// VerifyTargetWithOptions validates a .nshpkg package (via nsh verify), .pp archive, .ppb bundle, or plugin directory.
func VerifyTargetWithOptions(targetPath string, opts VerifyOptions) error {
	st, err := os.Stat(targetPath)
	if err != nil {
		return err
	}
	if !st.IsDir() && strings.EqualFold(filepath.Ext(targetPath), NshPackageExt) {
		return VerifyNshPackage(targetPath, opts.RootPath, opts.NshBin, opts.Runner)
	}
	if st.IsDir() {
		manifestPath := filepath.Join(targetPath, "plugin.toml")
		raw, err := os.ReadFile(manifestPath)
		if err != nil {
			return fmt.Errorf("missing plugin.toml in %s: %w", targetPath, err)
		}
		manifest, err := DecodeManifestBytes(raw)
		if err != nil {
			return fmt.Errorf("parse %s: %w", manifestPath, err)
		}
		if err := ValidateManifest(manifest); err != nil {
			return fmt.Errorf("%s: %w", manifestPath, err)
		}
		files, _ := toMapSlice(manifest["files"])
		for idx, entry := range files {
			relPath, _ := entry["path"].(string)
			if err := validateRelArchivePath(relPath); err != nil {
				return fmt.Errorf("files[%d]: %w", idx, err)
			}
			expSize, hasSz := toInt64(entry["size_bytes"])
			expSha, _ := entry["sha256"].(string)
			abs := filepath.Join(targetPath, filepath.FromSlash(relPath))
			sz, digest, err := SHA256File(abs)
			if err != nil {
				return fmt.Errorf("files[%d] %q: %w", idx, relPath, err)
			}
			if hasSz && sz != expSize {
				return fmt.Errorf("%q size mismatch: manifest=%d actual=%d", relPath, expSize, sz)
			}
			if expSha != "" && digest != expSha {
				return fmt.Errorf("%q sha256 mismatch: manifest=%s actual=%s", relPath, expSha, digest)
			}
		}
		fmt.Printf("Verified plugin dir %s (%d tracked files)\n", targetPath, len(files))
		return nil
	}

	ext := strings.ToLower(filepath.Ext(targetPath))
	zr, err := zip.OpenReader(targetPath)
	if err != nil {
		return fmt.Errorf("open archive %s: %w", targetPath, err)
	}
	defer zr.Close()

	switch ext {
	case PluginPackageExt:
		if err := verifyPluginZipReader(&zr.Reader, targetPath); err != nil {
			return err
		}
		fmt.Printf("Verified package %s\n", targetPath)
		return nil
	case PluginBundleExt:
		ppbBytes, err := readZipFileBytes(&zr.Reader, "ppb.toml")
		if err != nil {
			return fmt.Errorf("%s missing ppb.toml: %w", targetPath, err)
		}
		doc, err := DecodeManifestBytes(ppbBytes)
		if err != nil {
			return fmt.Errorf("%s invalid ppb.toml: %w", targetPath, err)
		}
		schemaVal, ok := toInt64(doc["schema"])
		if !ok || schemaVal != 1 {
			return fmt.Errorf("%s unsupported ppb.toml schema %v", targetPath, doc["schema"])
		}
		if _, err := ValidatePluginID(doc["id"]); err != nil {
			return fmt.Errorf("%s: %w", targetPath, err)
		}
		memberCount := 0
		for _, zf := range zr.File {
			if strings.HasPrefix(zf.Name, "plugins/") && strings.HasSuffix(strings.ToLower(zf.Name), PluginPackageExt) {
				rc, err := zf.Open()
				if err != nil {
					return err
				}
				data, readErr := io.ReadAll(rc)
				_ = rc.Close()
				if readErr != nil {
					return readErr
				}
				mzr, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
				if err != nil {
					return fmt.Errorf("%s member %s: %w", targetPath, zf.Name, err)
				}
				if err := verifyPluginZipReader(mzr, targetPath+"::"+zf.Name); err != nil {
					return err
				}
				memberCount++
			}
		}
		if memberCount == 0 {
			return fmt.Errorf("%s contains no plugins/*.pp members", targetPath)
		}
		fmt.Printf("Verified bundle %s (%d plugins)\n", targetPath, memberCount)
		return nil
	default:
		if err := verifyPluginZipReader(&zr.Reader, targetPath); err != nil {
			return err
		}
		fmt.Printf("Verified archive %s\n", targetPath)
		return nil
	}
}

// InitPlugin scaffolds a minimal valid declarative plugin directory ready for `pack` and `verify`.
func InitPlugin(opts InitOptions) error {
	if opts.Dir == "" {
		return fmt.Errorf("init requires target directory")
	}
	pluginID := opts.PluginID
	if pluginID == "" {
		base := strings.ToLower(filepath.Base(opts.Dir))
		base = strings.ReplaceAll(base, "_", "-")
		pluginID = "org.pitta." + base
	}
	if _, err := ValidatePluginID(pluginID); err != nil {
		return err
	}
	name := opts.Name
	if name == "" {
		name = pluginID
	}
	version := opts.Version
	if version == "" {
		version = "0.1.0"
	}
	category := opts.Category
	if category == "" {
		category = "view"
	}

	manifestPath := filepath.Join(opts.Dir, "plugin.toml")
	if !opts.Force && isRegularOrSymlinkFile(manifestPath) {
		return fmt.Errorf("%s already exists (pass --force to overwrite)", manifestPath)
	}
	if err := os.MkdirAll(opts.Dir, 0o755); err != nil {
		return err
	}

	uiPath := filepath.Join(opts.Dir, "ui_tree.json")
	if opts.Force || !isRegularOrSymlinkFile(uiPath) {
		starterUI := map[string]any{
			"type": "v_stack",
			"gap":  "sm",
			"children": []map[string]any{
				{
					"type":  "text",
					"text":  name,
					"style": "title",
					"tone":  "primary",
				},
				{
					"type":        "empty_state",
					"icon":        "sparkles",
					"title":       "插件就绪",
					"description": "使用 pitta-pack pack 打包并加载至 Pitta。",
				},
			},
		}
		uiBytes, err := json.MarshalIndent(starterUI, "", "  ")
		if err != nil {
			return err
		}
		uiBytes = append(uiBytes, '\n')
		if err := os.WriteFile(uiPath, uiBytes, 0o644); err != nil {
			return err
		}
	}

	uiSize, uiSha, err := SHA256File(uiPath)
	if err != nil {
		return err
	}
	manifest := map[string]any{
		"schema":        1,
		"id":            pluginID,
		"name":          name,
		"version":       version,
		"category":      category,
		"pitta_version": ">=0.2.0, <2.0.0",
		"license":       "MIT",
		"commercial_ok": true,
		"targets":       []string{"desktop"},
		"permissions":   []string{"ui.panel"},
		"extensions": []map[string]any{
			{
				"point":     "ui.tool_window",
				"driver":    "declarative_ui",
				"slot_id":   "main",
				"title":     name,
				"placement": "right",
				"ui_file":   "ui_tree.json",
			},
		},
		"files": []map[string]any{
			{
				"path":       "ui_tree.json",
				"size_bytes": uiSize,
				"sha256":     uiSha,
			},
		},
	}
	tomlText, err := DumpTOML(manifest)
	if err != nil {
		return err
	}
	if err := os.WriteFile(manifestPath, []byte(tomlText), 0o644); err != nil {
		return err
	}
	fmt.Printf("Initialized plugin scaffold in %s (%s v%s)\n", opts.Dir, pluginID, version)
	return nil
}
