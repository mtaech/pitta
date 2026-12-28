package main

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
)

const (
	NshPackageExt = ".nshpkg"
	defaultNshBin = "nsh"
)

// CommandRunner executes external CLI binaries such as `nsh`.
type CommandRunner interface {
	Run(name string, args ...string) ([]byte, error)
}

type execCommandRunner struct{}

func (execCommandRunner) Run(name string, args ...string) ([]byte, error) {
	cmd := exec.Command(name, args...)
	return cmd.CombinedOutput()
}

// ExtensionOptions configures packaging a signed nsh extension package (.nshpkg).
type ExtensionOptions struct {
	Entry    string
	AppDir   string
	HostID   string
	API      string
	ID       string
	Version  string
	Build    int
	KeyPath  string
	CertPath string
	OutPath  string
	RootPath string
	LegacyID string
	NshBin   string
}

// ExtensionManifestSidecar is written to <out>.manifest.json next to the built .nshpkg.
type ExtensionManifestSidecar struct {
	ID        string `json:"id"`
	LegacyID  string `json:"legacy_id"`
	Host      string `json:"host"`
	API       string `json:"api"`
	Version   string `json:"version"`
	Build     int    `json:"build"`
	Package   string `json:"package"`
	SizeBytes int64  `json:"size_bytes"`
	SHA256    string `json:"sha256"`
	Verified  bool   `json:"verified"`
}

// VerifyOptions configures `pitta-pack verify` (root public key and nsh binary for .nshpkg targets).
type VerifyOptions struct {
	RootPath string
	NshBin   string
	Runner   CommandRunner
}

func resolveNshBin(bin string) string {
	if strings.TrimSpace(bin) == "" {
		return defaultNshBin
	}
	return bin
}

func resolveRunner(runner CommandRunner) CommandRunner {
	if runner == nil {
		return execCommandRunner{}
	}
	return runner
}

// ValidateExtensionOptions checks all required flags, formats, and input paths for `extension`.
func ValidateExtensionOptions(opts ExtensionOptions) error {
	required := []struct {
		flag string
		val  string
	}{
		{"--entry", opts.Entry},
		{"--app", opts.AppDir},
		{"--host", opts.HostID},
		{"--api", opts.API},
		{"--id", opts.ID},
		{"--version", opts.Version},
		{"--key", opts.KeyPath},
		{"--cert", opts.CertPath},
		{"--out", opts.OutPath},
	}
	for _, item := range required {
		if strings.TrimSpace(item.val) == "" {
			return fmt.Errorf("extension requires %s", item.flag)
		}
	}
	if _, err := ValidatePluginID(opts.ID); err != nil {
		return fmt.Errorf("invalid --id: %w", err)
	}
	if _, err := ValidatePluginID(opts.HostID); err != nil {
		return fmt.Errorf("invalid --host: %w", err)
	}
	if opts.LegacyID != "" {
		if _, err := ValidatePluginID(opts.LegacyID); err != nil {
			return fmt.Errorf("invalid --legacy-id: %w", err)
		}
	}
	if err := ValidateNSHAPI(opts.API); err != nil {
		return fmt.Errorf("invalid --api: %w", err)
	}
	if opts.Build <= 0 {
		return fmt.Errorf("extension requires positive --build, got %d", opts.Build)
	}

	if !isRegularOrSymlinkFile(opts.Entry) {
		return fmt.Errorf("--entry file not found: %s", opts.Entry)
	}
	st, err := os.Stat(opts.AppDir)
	if err != nil || !st.IsDir() {
		return fmt.Errorf("--app directory not found: %s", opts.AppDir)
	}
	if !isRegularOrSymlinkFile(opts.KeyPath) {
		return fmt.Errorf("--key file not found: %s", opts.KeyPath)
	}
	if !isRegularOrSymlinkFile(opts.CertPath) {
		return fmt.Errorf("--cert file not found: %s", opts.CertPath)
	}
	if opts.RootPath != "" && !isRegularOrSymlinkFile(opts.RootPath) {
		return fmt.Errorf("--root file not found: %s", opts.RootPath)
	}
	return nil
}

// VerifyNshPackage verifies a signed .nshpkg archive via `nsh verify <target> --root <root>`.
func VerifyNshPackage(targetPath, rootPath, nshBin string, runner CommandRunner) error {
	if !isRegularOrSymlinkFile(targetPath) {
		return fmt.Errorf("extension package not found: %s", targetPath)
	}
	if strings.TrimSpace(rootPath) == "" {
		return fmt.Errorf("verifying %s requires --root <root.pub>", targetPath)
	}
	if !isRegularOrSymlinkFile(rootPath) {
		return fmt.Errorf("--root file not found: %s", rootPath)
	}
	out, err := resolveRunner(runner).Run(resolveNshBin(nshBin), "verify", targetPath, "--root", rootPath)
	if err != nil {
		msg := strings.TrimSpace(string(out))
		if msg != "" {
			return fmt.Errorf("nsh verify failed for %s: %w: %s", targetPath, err, msg)
		}
		return fmt.Errorf("nsh verify failed for %s: %w", targetPath, err)
	}
	fmt.Printf("Verified extension package %s\n", targetPath)
	return nil
}

// PackExtension invokes `nsh publish --extension`, optionally verifies with `--root`, and writes `<out>.manifest.json`.
func PackExtension(opts ExtensionOptions, runner CommandRunner) (*ExtensionManifestSidecar, error) {
	if err := ValidateExtensionOptions(opts); err != nil {
		return nil, err
	}
	if err := os.MkdirAll(filepath.Dir(opts.OutPath), 0o755); err != nil {
		return nil, err
	}

	r := resolveRunner(runner)
	nshBin := resolveNshBin(opts.NshBin)
	publishArgs := []string{
		"publish",
		opts.Entry,
		"--extension",
		"--app", opts.AppDir,
		"--host", opts.HostID,
		"--api", opts.API,
		"--id", opts.ID,
		"--app-version", opts.Version,
		"--build", strconv.Itoa(opts.Build),
		"--key", opts.KeyPath,
		"--cert", opts.CertPath,
		"--out", opts.OutPath,
	}
	if out, err := r.Run(nshBin, publishArgs...); err != nil {
		msg := strings.TrimSpace(string(out))
		if msg != "" {
			return nil, fmt.Errorf("nsh publish failed: %w: %s", err, msg)
		}
		return nil, fmt.Errorf("nsh publish failed: %w", err)
	}

	verified := false
	if opts.RootPath != "" {
		if err := VerifyNshPackage(opts.OutPath, opts.RootPath, nshBin, r); err != nil {
			return nil, err
		}
		verified = true
	}

	sizeBytes, sha256Hex, err := SHA256File(opts.OutPath)
	if err != nil {
		return nil, fmt.Errorf("hash output package %s: %w", opts.OutPath, err)
	}

	sidecar := &ExtensionManifestSidecar{
		ID:        opts.ID,
		LegacyID:  opts.LegacyID,
		Host:      opts.HostID,
		API:       opts.API,
		Version:   opts.Version,
		Build:     opts.Build,
		Package:   filepath.Base(opts.OutPath),
		SizeBytes: sizeBytes,
		SHA256:    sha256Hex,
		Verified:  verified,
	}
	data, err := json.MarshalIndent(sidecar, "", "  ")
	if err != nil {
		return nil, err
	}
	data = append(data, '\n')
	sidecarPath := opts.OutPath + ".manifest.json"
	if err := os.WriteFile(sidecarPath, data, 0o644); err != nil {
		return nil, fmt.Errorf("write sidecar %s: %w", sidecarPath, err)
	}

	fmt.Printf("Packed extension %s (%d bytes, sha256=%s..., verified=%v)\n", opts.OutPath, sizeBytes, sha256Hex[:12], verified)
	return sidecar, nil
}
