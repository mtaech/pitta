package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

type recordedCmd struct {
	name string
	args []string
}

type mockRunner struct {
	calls []recordedCmd
	fn    func(name string, args ...string) ([]byte, error)
}

func (m *mockRunner) Run(name string, args ...string) ([]byte, error) {
	cp := append([]string(nil), args...)
	m.calls = append(m.calls, recordedCmd{name: name, args: cp})
	if m.fn != nil {
		return m.fn(name, args...)
	}
	return nil, nil
}

func baseSchema2Manifest() map[string]any {
	return map[string]any{
		"schema":        int64(2),
		"id":            "com.pitta.ext.workbench",
		"name":          "Recognition Workbench",
		"version":       "1.0.0",
		"category":      "recognition",
		"license":       "MIT",
		"commercial_ok": true,
		"extension_id":  "com.pitta.ext.workbench",
	}
}

func TestValidateManifestSchema1Preserved(t *testing.T) {
	valid := map[string]any{
		"schema":        int64(1),
		"id":            "pitta.test.v1",
		"name":          "Test V1",
		"version":       "1.0.0",
		"category":      "view",
		"pitta_version": ">=0.2.0",
		"license":       "MIT",
		"commercial_ok": true,
		"extensions": []map[string]any{
			{"point": "ui.tool_window"},
		},
	}
	if err := ValidateManifest(valid); err != nil {
		t.Fatalf("valid schema 1 rejected: %v", err)
	}

	// Still requires pitta_version / min_pitta_version.
	missingPV := DeepCopyMap(valid)
	delete(missingPV, "pitta_version")
	if err := ValidateManifest(missingPV); err == nil {
		t.Fatalf("schema 1 without pitta_version must fail")
	}

	// Still requires [[extensions]] even if extension_id is set.
	missingExt := DeepCopyMap(valid)
	delete(missingExt, "extensions")
	missingExt["extension_id"] = "com.pitta.ext.test"
	if err := ValidateManifest(missingExt); err == nil {
		t.Fatalf("schema 1 without [[extensions]] must fail")
	}

	// Unsupported schemas rejected.
	for _, bad := range []any{int64(0), int64(3), "2", nil} {
		m := DeepCopyMap(valid)
		m["schema"] = bad
		if err := ValidateManifest(m); err == nil {
			t.Fatalf("schema=%v must fail", bad)
		}
	}
}

func TestValidateManifestSchema2ValidAndOptionalFields(t *testing.T) {
	// Minimal schema 2 with extension_id only (no [[extensions]], no pitta_version).
	if err := ValidateManifest(baseSchema2Manifest()); err != nil {
		t.Fatalf("minimal schema 2 with extension_id rejected: %v", err)
	}

	// Minimal schema 2 with [[extensions]] only (no extension_id).
	withExts := baseSchema2Manifest()
	delete(withExts, "extension_id")
	withExts["extensions"] = []map[string]any{
		{"point": "ui.tool_window", "driver": "declarative_ui"},
	}
	if err := ValidateManifest(withExts); err != nil {
		t.Fatalf("schema 2 with [[extensions]] only rejected: %v", err)
	}

	// All optional fields across every valid worker_mode.
	for _, mode := range []string{"none", "process", "host"} {
		full := baseSchema2Manifest()
		full["build"] = int64(42)
		full["legacy_id"] = "pitta.recognition.workbench"
		full["nsh_api"] = "1.0"
		full["extension_package"] = "com.pitta.ext.workbench-42.nshpkg"
		full["worker_mode"] = mode
		full["extensions"] = []map[string]any{
			{"point": "ui.popover"},
		}
		if err := ValidateManifest(full); err != nil {
			t.Fatalf("full schema 2 (worker_mode=%q) rejected: %v", mode, err)
		}
	}
}

func TestValidateManifestSchema2InvalidCases(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(m map[string]any)
	}{
		{"missing id", func(m map[string]any) { delete(m, "id") }},
		{"bad id", func(m map[string]any) { m["id"] = "../evil" }},
		{"missing name", func(m map[string]any) { m["name"] = "   " }},
		{"missing version", func(m map[string]any) { delete(m, "version") }},
		{"missing category", func(m map[string]any) { delete(m, "category") }},
		{"missing license", func(m map[string]any) { delete(m, "license") }},
		{"missing commercial_ok", func(m map[string]any) { delete(m, "commercial_ok") }},
		{"non-bool commercial_ok", func(m map[string]any) { m["commercial_ok"] = "true" }},
		{"missing both extensions and extension_id", func(m map[string]any) { delete(m, "extension_id") }},
		{"build zero", func(m map[string]any) { m["build"] = int64(0) }},
		{"build negative", func(m map[string]any) { m["build"] = int64(-3) }},
		{"build string", func(m map[string]any) { m["build"] = "1" }},
		{"empty extension_id", func(m map[string]any) { m["extension_id"] = "" }},
		{"bad extension_id", func(m map[string]any) { m["extension_id"] = "Bad..ID" }},
		{"empty legacy_id", func(m map[string]any) { m["legacy_id"] = " " }},
		{"bad legacy_id", func(m map[string]any) { m["legacy_id"] = "UPPER" }},
		{"nsh_api missing minor", func(m map[string]any) { m["nsh_api"] = "1" }},
		{"nsh_api semver", func(m map[string]any) { m["nsh_api"] = "1.0.0" }},
		{"nsh_api prefixed", func(m map[string]any) { m["nsh_api"] = "v1.0" }},
		{"nsh_api non-string", func(m map[string]any) { m["nsh_api"] = 1.0 }},
		{"empty extension_package", func(m map[string]any) { m["extension_package"] = "  " }},
		{"invalid worker_mode", func(m map[string]any) { m["worker_mode"] = "wasm" }},
		{"non-string worker_mode", func(m map[string]any) { m["worker_mode"] = 1 }},
		{"extensions empty array", func(m map[string]any) { m["extensions"] = []any{} }},
		{"extensions entry missing point", func(m map[string]any) {
			m["extensions"] = []map[string]any{{"driver": "declarative_ui"}}
		}},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			m := baseSchema2Manifest()
			tc.mutate(m)
			if err := ValidateManifest(m); err == nil {
				t.Fatalf("expected error for case %q, got nil", tc.name)
			}
		})
	}
}

func TestDumpTOMLSchema2DeterministicOrder(t *testing.T) {
	m := baseSchema2Manifest()
	m["legacy_id"] = "pitta.recognition.workbench"
	m["build"] = int64(7)
	m["nsh_api"] = "1.0"
	m["extension_package"] = "workbench-7.nshpkg"
	m["worker_mode"] = "none"
	m["vendor"] = "Pitta Official"
	m["summary"] = "Workbench extension"
	m["targets"] = []string{"desktop"}
	m["permissions"] = []string{"photo.read"}

	text, err := DumpTOML(m)
	if err != nil {
		t.Fatalf("DumpTOML failed: %v", err)
	}
	wantPrefixes := []string{
		"schema = 2",
		"id = \"com.pitta.ext.workbench\"",
		"legacy_id = \"pitta.recognition.workbench\"",
		"extension_id = \"com.pitta.ext.workbench\"",
		"name = \"Recognition Workbench\"",
		"version = \"1.0.0\"",
		"build = 7",
		"category = \"recognition\"",
		"vendor = \"Pitta Official\"",
		"summary = \"Workbench extension\"",
		"nsh_api = \"1.0\"",
		"extension_package = \"workbench-7.nshpkg\"",
		"worker_mode = \"none\"",
		"license = \"MIT\"",
		"commercial_ok = true",
		"targets = [\"desktop\"]",
		"permissions = [\"photo.read\"]",
	}
	lines := strings.Split(strings.TrimSpace(text), "\n")
	if !reflect.DeepEqual(lines, wantPrefixes) {
		t.Fatalf("unexpected TOML order:\ngot:\n%s\nwant:\n%s", text, strings.Join(wantPrefixes, "\n"))
	}

	// Verify round-trip stays valid under schema 2.
	decoded, err := DecodeManifestBytes([]byte(text))
	if err != nil {
		t.Fatal(err)
	}
	if err := ValidateManifest(decoded); err != nil {
		t.Fatalf("round-trip ValidateManifest failed: %v", err)
	}
}

func TestVerifyTargetAcceptsSchema2PluginDirAndPP(t *testing.T) {
	tmp := t.TempDir()
	plugDir := filepath.Join(tmp, "ext-meta")
	if err := os.MkdirAll(plugDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(plugDir, "meta.json"), []byte(`{"ok":true}`+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	manifest := baseSchema2Manifest()
	manifest["build"] = int64(2)
	manifest["legacy_id"] = "pitta.recognition.workbench"
	manifest["nsh_api"] = "1.0"
	manifest["worker_mode"] = "none"
	tomlText, err := DumpTOML(manifest)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(plugDir, "plugin.toml"), []byte(tomlText), 0o644); err != nil {
		t.Fatal(err)
	}

	if err := VerifyTarget(plugDir); err != nil {
		t.Fatalf("VerifyTarget schema 2 dir failed: %v", err)
	}
	arc, err := PackDir(PackDirOptions{
		PluginDir:     plugDir,
		OutDir:        filepath.Join(tmp, "dist"),
		WriteManifest: true,
	})
	if err != nil {
		t.Fatalf("PackDir schema 2 failed: %v", err)
	}
	if err := VerifyTarget(arc); err != nil {
		t.Fatalf("VerifyTarget schema 2 .pp failed: %v", err)
	}
	if err := VerifyTarget(plugDir); err != nil {
		t.Fatalf("VerifyTarget schema 2 dir after WriteManifest failed: %v", err)
	}
}

type extFixtures struct {
	entry   string
	appDir  string
	key     string
	cert    string
	root    string
	outPath string
}

func makeExtFixtures(t *testing.T) extFixtures {
	t.Helper()
	tmp := t.TempDir()
	appDir := filepath.Join(tmp, "host")
	if err := os.MkdirAll(appDir, 0o755); err != nil {
		t.Fatal(err)
	}
	write := func(name string, data string) string {
		p := filepath.Join(tmp, name)
		if err := os.WriteFile(p, []byte(data), 0o644); err != nil {
			t.Fatal(err)
		}
		return p
	}
	return extFixtures{
		entry:   write("index.tsx", "export default function activate() {}\n"),
		appDir:  appDir,
		key:     write("release.secret", "secret-placeholder\n"),
		cert:    write("release.cert", "cert-placeholder\n"),
		root:    write("root.pub", "root-placeholder\n"),
		outPath: filepath.Join(tmp, "out", "com.pitta.ext.demo-3.nshpkg"),
	}
}

func TestPackExtensionMockedPublishAndVerify(t *testing.T) {
	fx := makeExtFixtures(t)
	pkgBytes := bytes.Repeat([]byte("NSHPKG_PAYLOAD_"), 32)
	mr := &mockRunner{
		fn: func(name string, args ...string) ([]byte, error) {
			if len(args) > 0 && args[0] == "publish" {
				if err := os.WriteFile(fx.outPath, pkgBytes, 0o644); err != nil {
					return nil, err
				}
				return []byte("published\n"), nil
			}
			return []byte("valid\n"), nil
		},
	}

	opts := ExtensionOptions{
		Entry:    fx.entry,
		AppDir:   fx.appDir,
		HostID:   "com.pitta.desktop",
		API:      "1.0",
		ID:       "com.pitta.ext.demo",
		Version:  "1.2.3",
		Build:    3,
		KeyPath:  fx.key,
		CertPath: fx.cert,
		OutPath:  fx.outPath,
		RootPath: fx.root,
		LegacyID: "pitta.bundled.demo",
		NshBin:   "/custom/nsh",
	}
	sidecar, err := PackExtension(opts, mr)
	if err != nil {
		t.Fatalf("PackExtension failed: %v", err)
	}

	if len(mr.calls) != 2 {
		t.Fatalf("expected 2 commands (publish + verify), got %d: %+v", len(mr.calls), mr.calls)
	}
	wantPublish := []string{
		"publish", fx.entry,
		"--extension",
		"--app", fx.appDir,
		"--host", "com.pitta.desktop",
		"--api", "1.0",
		"--id", "com.pitta.ext.demo",
		"--app-version", "1.2.3",
		"--build", "3",
		"--key", fx.key,
		"--cert", fx.cert,
		"--out", fx.outPath,
	}
	if mr.calls[0].name != "/custom/nsh" || !reflect.DeepEqual(mr.calls[0].args, wantPublish) {
		t.Fatalf("unexpected publish call:\ngot:  %s %v\nwant: /custom/nsh %v", mr.calls[0].name, mr.calls[0].args, wantPublish)
	}
	wantVerify := []string{"verify", fx.outPath, "--root", fx.root}
	if mr.calls[1].name != "/custom/nsh" || !reflect.DeepEqual(mr.calls[1].args, wantVerify) {
		t.Fatalf("unexpected verify call:\ngot:  %s %v\nwant: /custom/nsh %v", mr.calls[1].name, mr.calls[1].args, wantVerify)
	}

	// Validate sidecar JSON written to <out>.manifest.json.
	sidecarBytes, err := os.ReadFile(fx.outPath + ".manifest.json")
	if err != nil {
		t.Fatalf("sidecar file missing: %v", err)
	}
	var raw map[string]any
	if err := json.Unmarshal(sidecarBytes, &raw); err != nil {
		t.Fatal(err)
	}
	for _, k := range []string{"id", "legacy_id", "host", "api", "version", "build", "package", "size_bytes", "sha256", "verified"} {
		if _, ok := raw[k]; !ok {
			t.Fatalf("sidecar JSON missing key %q: %s", k, string(sidecarBytes))
		}
	}
	if sidecar.ID != "com.pitta.ext.demo" ||
		sidecar.LegacyID != "pitta.bundled.demo" ||
		sidecar.Host != "com.pitta.desktop" ||
		sidecar.API != "1.0" ||
		sidecar.Version != "1.2.3" ||
		sidecar.Build != 3 ||
		sidecar.Package != filepath.Base(fx.outPath) ||
		sidecar.SizeBytes != int64(len(pkgBytes)) ||
		sidecar.SHA256 != SHA256Bytes(pkgBytes) ||
		!sidecar.Verified {
		t.Fatalf("unexpected sidecar contents: %+v", sidecar)
	}
}

func TestPackExtensionWithoutRootSkipsVerify(t *testing.T) {
	fx := makeExtFixtures(t)
	pkgBytes := []byte("UNVERIFIED_PKG")
	mr := &mockRunner{
		fn: func(name string, args ...string) ([]byte, error) {
			return nil, os.WriteFile(fx.outPath, pkgBytes, 0o644)
		},
	}
	sidecar, err := PackExtension(ExtensionOptions{
		Entry:    fx.entry,
		AppDir:   fx.appDir,
		HostID:   "com.pitta.desktop",
		API:      "1.0",
		ID:       "com.pitta.ext.demo",
		Version:  "0.1.0",
		Build:    1,
		KeyPath:  fx.key,
		CertPath: fx.cert,
		OutPath:  fx.outPath,
	}, mr)
	if err != nil {
		t.Fatalf("PackExtension without --root failed: %v", err)
	}
	if len(mr.calls) != 1 || mr.calls[0].name != "nsh" {
		t.Fatalf("expected single default `nsh publish` call, got %+v", mr.calls)
	}
	if sidecar.Verified || sidecar.LegacyID != "" {
		t.Fatalf("expected verified=false and empty legacy_id, got %+v", sidecar)
	}
}

func TestPackExtensionErrorPaths(t *testing.T) {
	base := func() ExtensionOptions {
		fx := makeExtFixtures(t)
		return ExtensionOptions{
			Entry:    fx.entry,
			AppDir:   fx.appDir,
			HostID:   "com.pitta.desktop",
			API:      "1.0",
			ID:       "com.pitta.ext.demo",
			Version:  "1.0.0",
			Build:    1,
			KeyPath:  fx.key,
			CertPath: fx.cert,
			OutPath:  fx.outPath,
			RootPath: fx.root,
		}
	}

	invalidCases := []struct {
		name   string
		mutate func(*ExtensionOptions)
	}{
		{"missing entry", func(o *ExtensionOptions) { o.Entry = "" }},
		{"missing app", func(o *ExtensionOptions) { o.AppDir = "" }},
		{"missing host", func(o *ExtensionOptions) { o.HostID = "" }},
		{"missing api", func(o *ExtensionOptions) { o.API = "" }},
		{"missing id", func(o *ExtensionOptions) { o.ID = "" }},
		{"missing version", func(o *ExtensionOptions) { o.Version = "" }},
		{"missing key", func(o *ExtensionOptions) { o.KeyPath = "" }},
		{"missing cert", func(o *ExtensionOptions) { o.CertPath = "" }},
		{"missing out", func(o *ExtensionOptions) { o.OutPath = "" }},
		{"bad api", func(o *ExtensionOptions) { o.API = "1.0.0" }},
		{"zero build", func(o *ExtensionOptions) { o.Build = 0 }},
		{"negative build", func(o *ExtensionOptions) { o.Build = -2 }},
		{"bad id", func(o *ExtensionOptions) { o.ID = "bad..id" }},
		{"bad host", func(o *ExtensionOptions) { o.HostID = "BAD HOST" }},
		{"bad legacy id", func(o *ExtensionOptions) { o.LegacyID = "BAD" }},
		{"nonexistent key", func(o *ExtensionOptions) { o.KeyPath = filepath.Join(filepath.Dir(o.KeyPath), "missing.secret") }},
		{"nonexistent entry", func(o *ExtensionOptions) { o.Entry = filepath.Join(filepath.Dir(o.Entry), "missing.tsx") }},
		{"nonexistent app", func(o *ExtensionOptions) { o.AppDir = filepath.Join(o.AppDir, "missing") }},
		{"nonexistent cert", func(o *ExtensionOptions) { o.CertPath = filepath.Join(filepath.Dir(o.CertPath), "missing.cert") }},
		{"nonexistent root", func(o *ExtensionOptions) { o.RootPath = filepath.Join(filepath.Dir(o.RootPath), "missing.pub") }},
	}
	for _, tc := range invalidCases {
		t.Run(tc.name, func(t *testing.T) {
			o := base()
			tc.mutate(&o)
			mr := &mockRunner{}
			if _, err := PackExtension(o, mr); err == nil {
				t.Fatalf("expected error for %q, got nil", tc.name)
			}
			if len(mr.calls) != 0 {
				t.Fatalf("runner must not be called for invalid args in %q", tc.name)
			}
		})
	}

	// Publish command fails.
	t.Run("publish failure", func(t *testing.T) {
		o := base()
		mr := &mockRunner{fn: func(string, ...string) ([]byte, error) {
			return []byte("certificate does not cover app"), errors.New("exit status 1")
		}}
		_, err := PackExtension(o, mr)
		if err == nil || !strings.Contains(err.Error(), "certificate does not cover app") {
			t.Fatalf("expected publish stderr in error, got %v", err)
		}
		if _, statErr := os.Stat(o.OutPath + ".manifest.json"); statErr == nil {
			t.Fatalf("sidecar must not be written when publish fails")
		}
	})

	// Verify command fails after publish succeeds.
	t.Run("verify failure", func(t *testing.T) {
		o := base()
		mr := &mockRunner{fn: func(_ string, args ...string) ([]byte, error) {
			if args[0] == "publish" {
				return nil, os.WriteFile(o.OutPath, []byte("PKG"), 0o644)
			}
			return []byte("invalid signature"), errors.New("exit status 1")
		}}
		_, err := PackExtension(o, mr)
		if err == nil || !strings.Contains(err.Error(), "invalid signature") {
			t.Fatalf("expected verify error output, got %v", err)
		}
		if _, statErr := os.Stat(o.OutPath + ".manifest.json"); statErr == nil {
			t.Fatalf("sidecar must not be written when verify fails")
		}
	})

	// Publish succeeds but does not write output file.
	t.Run("missing output after publish", func(t *testing.T) {
		o := base()
		o.RootPath = ""
		mr := &mockRunner{}
		if _, err := PackExtension(o, mr); err == nil {
			t.Fatalf("expected error when output package is missing")
		}
	})
}

func TestVerifyNshPackageAndCLI(t *testing.T) {
	tmp := t.TempDir()
	pkg := filepath.Join(tmp, "demo.nshpkg")
	root := filepath.Join(tmp, "root.pub")
	_ = os.WriteFile(pkg, []byte("FAKE_NSHPKG"), 0o644)
	_ = os.WriteFile(root, []byte("FAKE_ROOT"), 0o644)

	// Missing --root fails cleanly.
	if err := VerifyTarget(pkg); err == nil || !strings.Contains(err.Error(), "--root") {
		t.Fatalf("expected missing --root error, got %v", err)
	}

	// Missing root file fails cleanly.
	if err := VerifyTargetWithOptions(pkg, VerifyOptions{
		RootPath: filepath.Join(tmp, "nope.pub"),
		Runner:   &mockRunner{},
	}); err == nil {
		t.Fatalf("expected error for missing root file")
	}

	// Invalid signature propagates error.
	badRunner := &mockRunner{fn: func(string, ...string) ([]byte, error) {
		return []byte("bad signature"), errors.New("exit status 1")
	}}
	if err := VerifyTargetWithOptions(pkg, VerifyOptions{
		RootPath: root,
		Runner:   badRunner,
	}); err == nil || !strings.Contains(err.Error(), "bad signature") {
		t.Fatalf("expected verify failure output, got %v", err)
	}

	// Valid mocked verify succeeds with exact argv.
	okRunner := &mockRunner{}
	if err := VerifyTargetWithOptions(pkg, VerifyOptions{
		RootPath: root,
		NshBin:   "custom-nsh",
		Runner:   okRunner,
	}); err != nil {
		t.Fatalf("expected mocked verify success, got %v", err)
	}
	want := []string{"verify", pkg, "--root", root}
	if len(okRunner.calls) != 1 || okRunner.calls[0].name != "custom-nsh" || !reflect.DeepEqual(okRunner.calls[0].args, want) {
		t.Fatalf("unexpected verify call: %+v", okRunner.calls)
	}

	// End-to-end CLI run() with a fake nsh script covering both `extension` and `verify`.
	fakeNsh := filepath.Join(tmp, "fake-nsh")
	script := `#!/bin/sh
set -eu
cmd="$1"
shift
case "$cmd" in
  publish)
    out=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "--out" ]; then
        out="$arg"
      fi
      prev="$arg"
    done
    printf "FAKE_SIGNED_EXT" > "$out"
    ;;
  verify)
    [ "$2" = "--root" ] || exit 2
    [ -f "$1" ] && [ -f "$3" ] || exit 3
    ;;
  *)
    exit 4
    ;;
esac
`
	if err := os.WriteFile(fakeNsh, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	fx := makeExtFixtures(t)
	if err := run([]string{
		"extension",
		"--entry", fx.entry,
		"--app", fx.appDir,
		"--host", "com.pitta.desktop",
		"--api", "1.0",
		"--id", "com.pitta.ext.cli-test",
		"--version", "0.2.0",
		"--build", "5",
		"--key", fx.key,
		"--cert", fx.cert,
		"--out", fx.outPath,
		"--root", fx.root,
		"--legacy-id", "pitta.cli.test",
		"--nsh-bin", fakeNsh,
	}); err != nil {
		t.Fatalf("CLI extension subcommand failed: %v", err)
	}
	if err := run([]string{"verify", fx.outPath, "--root", fx.root, "--nsh-bin", fakeNsh}); err != nil {
		t.Fatalf("CLI verify .nshpkg subcommand failed: %v", err)
	}
	if err := run([]string{"verify", fx.outPath}); err == nil {
		t.Fatalf("CLI verify .nshpkg without --root must fail")
	}
}

func TestVerifyRealNshSpikePackage(t *testing.T) {
	nshPath, err := exec.LookPath("nsh")
	if err != nil {
		t.Skip("nsh CLI not found in PATH")
	}
	repoRoot := filepath.Join("..", "..")
	pkgPath := filepath.Join(repoRoot, ".scratch", "nsh-ext-spike", "out", "hello.nshpkg")
	rootPath := filepath.Join(repoRoot, ".scratch", "nsh-ext-spike", "keys", "root.pub")
	if !isRegularOrSymlinkFile(pkgPath) || !isRegularOrSymlinkFile(rootPath) {
		t.Skip("nsh spike fixture not present")
	}
	absPkg, _ := filepath.Abs(pkgPath)
	absRoot, _ := filepath.Abs(rootPath)

	if err := VerifyTargetWithOptions(absPkg, VerifyOptions{
		RootPath: absRoot,
		NshBin:   nshPath,
	}); err != nil {
		t.Fatalf("real nsh verify failed: %v", err)
	}

	// Wrong/corrupted root key must fail cleanly.
	badRoot := filepath.Join(t.TempDir(), "bad-root.pub")
	_ = os.WriteFile(badRoot, []byte("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n"), 0o644)
	if err := VerifyTargetWithOptions(absPkg, VerifyOptions{
		RootPath: badRoot,
		NshBin:   nshPath,
	}); err == nil {
		t.Fatalf("real nsh verify with wrong root must fail")
	}
}
