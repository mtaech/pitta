package main

import (
	"archive/zip"
	"bytes"
	"encoding/json"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func readZipMap(t *testing.T, archivePath string) map[string]struct {
	file *zip.File
	data []byte
} {
	t.Helper()
	zr, err := zip.OpenReader(archivePath)
	if err != nil {
		t.Fatalf("open zip %s: %v", archivePath, err)
	}
	defer zr.Close()

	out := make(map[string]struct {
		file *zip.File
		data []byte
	}, len(zr.File))
	for _, f := range zr.File {
		rc, err := f.Open()
		if err != nil {
			t.Fatalf("open entry %s: %v", f.Name, err)
		}
		var buf bytes.Buffer
		if _, err := buf.ReadFrom(rc); err != nil {
			_ = rc.Close()
			t.Fatalf("read entry %s: %v", f.Name, err)
		}
		_ = rc.Close()
		out[f.Name] = struct {
			file *zip.File
			data []byte
		}{file: f, data: buf.Bytes()}
	}
	return out
}

func assertZipExecBit(t *testing.T, zf *zip.File, expectExec bool) {
	t.Helper()
	mode := zf.Mode()
	if !mode.IsRegular() {
		t.Fatalf("%s expected regular file mode, got %v", zf.Name, mode)
	}
	perm := mode.Perm()
	if expectExec {
		if perm&0o111 != 0o111 {
			t.Fatalf("%s expected exec bits 0755, got %#o", zf.Name, perm)
		}
	} else {
		if perm != 0o644 {
			t.Fatalf("%s expected 0644 mode, got %#o", zf.Name, perm)
		}
	}
}

func TestPackDirWeightsAndHashes(t *testing.T) {
	tmp := t.TempDir()
	sampleDir := filepath.Join(tmp, "mock-plugin")
	if err := os.MkdirAll(filepath.Join(sampleDir, "assets"), 0o755); err != nil {
		t.Fatal(err)
	}
	onnxBytes := bytes.Repeat([]byte("ONNX_DUMMY_WEIGHTS_"), 128)
	npyBytes := append([]byte("\x93NUMPY\x01\x00"), bytes.Repeat([]byte("\x00\x00\x80?"), 256)...)
	jsonBytes := []byte("{\"labels\": [\"Passer montanus\", \"Pitta nympha\"]}\n")
	wasmBytes := []byte("\x00asm\x01\x00\x00\x00")

	mustWrite := func(rel string, data []byte) {
		if err := os.WriteFile(filepath.Join(sampleDir, rel), data, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	mustWrite("mock.onnx", onnxBytes)
	mustWrite("mock.npy", npyBytes)
	mustWrite(filepath.Join("assets", "labels.json"), jsonBytes)
	mustWrite("plugin.wasm", wasmBytes)
	mustWrite("plugin.toml", []byte(`schema = 1
id = "org.example.selftest"
name = "Self-Test Plugin"
version = "0.1.0"
category = "recognition"
vendor = "Pitta Test"
pitta_version = ">=0.2.0, <2.0.0"
wit_world = "pitta:plugin@0.1.0"
onnx_opset = 18
license = "MIT"
commercial_ok = true
targets = ["desktop"]
permissions = ["ui.panel", "photo.read"]

[[extensions]]
point = "recognize.specialist"
driver = "wasm"
wasm_file = "plugin.wasm"
model_file = "mock.onnx"
emb_npy = "mock.npy"
labels_file = "assets/labels.json"
`))

	outDir := filepath.Join(tmp, "out")
	arc, err := PackDir(PackDirOptions{PluginDir: sampleDir, OutDir: outDir})
	if err != nil {
		t.Fatalf("PackDir failed: %v", err)
	}
	if filepath.Base(arc) != "org.example.selftest-0.1.0.pp" {
		t.Fatalf("unexpected archive name: %s", arc)
	}
	entries := readZipMap(t, arc)
	tomlEntry, ok := entries["plugin.toml"]
	if !ok || tomlEntry.file.Method != zip.Deflate {
		t.Fatalf("plugin.toml missing or not Deflate")
	}
	parsed, err := DecodeManifestBytes(tomlEntry.data)
	if err != nil {
		t.Fatal(err)
	}
	if err := ValidateManifest(parsed); err != nil {
		t.Fatal(err)
	}
	files, _ := toMapSlice(parsed["files"])
	fileMap := make(map[string]map[string]any, len(files))
	for _, f := range files {
		fileMap[f["path"].(string)] = f
	}

	expected := map[string]struct {
		raw    []byte
		method uint16
	}{
		"mock.onnx":          {onnxBytes, zip.Store},
		"mock.npy":           {npyBytes, zip.Store},
		"assets/labels.json": {jsonBytes, zip.Deflate},
		"plugin.wasm":        {wasmBytes, zip.Deflate},
	}
	if len(fileMap) != len(expected) {
		t.Fatalf("files count mismatch: got %d want %d", len(fileMap), len(expected))
	}
	for rel, exp := range expected {
		ze, ok := entries[rel]
		if !ok {
			t.Fatalf("missing archive entry %s", rel)
		}
		if ze.file.Method != exp.method {
			t.Fatalf("%s method=%d want=%d", rel, ze.file.Method, exp.method)
		}
		if !bytes.Equal(ze.data, exp.raw) {
			t.Fatalf("%s data mismatch", rel)
		}
		fm := fileMap[rel]
		sz, _ := toInt64(fm["size_bytes"])
		if sz != int64(len(exp.raw)) || fm["sha256"] != SHA256Bytes(exp.raw) {
			t.Fatalf("%s manifest metadata mismatch: %+v", rel, fm)
		}
	}
	if err := VerifyTarget(arc); err != nil {
		t.Fatalf("VerifyTarget failed: %v", err)
	}
}

func TestPackDirBinExecAndIgnoreFilters(t *testing.T) {
	tmp := t.TempDir()
	binPluginDir := filepath.Join(tmp, "mock-bin-plugin")
	for _, sub := range []string{"bin", "src", filepath.Join("target", "debug")} {
		if err := os.MkdirAll(filepath.Join(binPluginDir, sub), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	stems := []string{
		"photo-plugin-vision",
		"photo-plugin-tools",
		"photo-plugin-xmp",
		"photo-plugin-records",
		"photo-plugin-studio",
		"photo-plugin-archive",
		"photo-plugin-footprint",
		"photo-plugin-birdreport",
		"photo-plugin-ebird",
		"photo-plugin-atlas",
		"photo-plugin-recognition-workbench",
	}
	payloads := make(map[string][]byte, len(stems))
	for _, stem := range stems {
		data := append([]byte("\x7fELF"+stem), bytes.Repeat([]byte("_BIN_"), 8)...)
		payloads[stem] = data
		if err := os.WriteFile(filepath.Join(binPluginDir, "bin", stem), data, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	excluded := []string{
		filepath.Join("src", "main.rs"),
		filepath.Join("target", "debug", "junk"),
		"Cargo.toml",
		"Cargo.lock",
		ProcessTemplateFile,
	}
	for _, rel := range excluded {
		p := filepath.Join(binPluginDir, rel)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte("ignored"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(filepath.Join(binPluginDir, "plugin.toml"), []byte(`schema = 1
id = "org.example.binpack"
name = "Bin Pack Self-Test"
version = "0.3.0"
category = "recognition"
vendor = "Pitta Test"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
targets = ["desktop"]

[[extensions]]
point = "recognize.specialist"
driver = "process"
`), 0o644); err != nil {
		t.Fatal(err)
	}

	arc, err := PackDir(PackDirOptions{PluginDir: binPluginDir, OutDir: filepath.Join(tmp, "out")})
	if err != nil {
		t.Fatal(err)
	}
	entries := readZipMap(t, arc)
	for _, stem := range stems {
		rel := "bin/" + stem
		ze, ok := entries[rel]
		if !ok {
			t.Fatalf("missing %s", rel)
		}
		assertZipExecBit(t, ze.file, true)
		if !bytes.Equal(ze.data, payloads[stem]) {
			t.Fatalf("%s content mismatch", rel)
		}
	}
	for _, ex := range excluded {
		if _, ok := entries[filepath.ToSlash(ex)]; ok {
			t.Fatalf("--pack-dir leaked excluded file %s", ex)
		}
	}
}

func TestPackDirProcessBinaryAndWindowsExe(t *testing.T) {
	tmp := t.TempDir()
	procDir := filepath.Join(tmp, "mock-process-plugin")
	if err := os.MkdirAll(procDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(procDir, "plugin.toml"), []byte(`schema = 1
id = "org.example.procpack"
name = "Process Pack Self-Test"
version = "0.4.0"
category = "interop"
vendor = "Pitta Test"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
targets = ["desktop"]

[process]
command = "bin/photo-plugin-xmp"

[[extensions]]
point = "metadata.sidecar"
driver = "process"
`), 0o644); err != nil {
		t.Fatal(err)
	}

	outDir := filepath.Join(tmp, "out")
	if _, err := PackDir(PackDirOptions{PluginDir: procDir, OutDir: outDir}); err == nil {
		t.Fatalf("PackDir must fail when [process] binary is missing")
	}

	extBin := filepath.Join(tmp, "photo-plugin-xmp-ext")
	extBytes := bytes.Repeat([]byte("EXT_XMP_BINARY"), 16)
	if err := os.WriteFile(extBin, extBytes, 0o644); err != nil {
		t.Fatal(err)
	}
	procArc, err := PackDir(PackDirOptions{
		PluginDir:      procDir,
		OutDir:         outDir,
		PluginBinaries: map[string]string{"photo-plugin-xmp": extBin},
	})
	if err != nil {
		t.Fatal(err)
	}
	entries := readZipMap(t, procArc)
	assertZipExecBit(t, entries["bin/photo-plugin-xmp"].file, true)
	assertZipExecBit(t, entries["plugin.toml"].file, false)
	if !bytes.Equal(entries["bin/photo-plugin-xmp"].data, extBytes) {
		t.Fatalf("injected binary mismatch")
	}

	if err := os.WriteFile(filepath.Join(procDir, "data.json"), []byte("{\"ok\": true}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	winBin := filepath.Join(tmp, "photo-plugin-xmp.exe")
	if err := os.WriteFile(winBin, bytes.Repeat([]byte("MZ_WIN_XMP_"), 16), 0o644); err != nil {
		t.Fatal(err)
	}
	winArc, err := PackDir(PackDirOptions{
		PluginDir:      procDir,
		OutDir:         outDir,
		WriteManifest:  true,
		PluginBinaries: map[string]string{"photo-plugin-xmp": winBin},
	})
	if err != nil {
		t.Fatal(err)
	}
	winEntries := readZipMap(t, winArc)
	if _, ok := winEntries["bin/photo-plugin-xmp.exe"]; !ok {
		t.Fatalf("missing bin/photo-plugin-xmp.exe")
	}
	if _, ok := winEntries["bin/photo-plugin-xmp"]; ok {
		t.Fatalf("unexpected non-.exe binary in Windows archive")
	}
	assertZipExecBit(t, winEntries["bin/photo-plugin-xmp.exe"].file, true)
	arcManifest, err := DecodeManifestBytes(winEntries["plugin.toml"].data)
	if err != nil {
		t.Fatal(err)
	}
	if arcManifest["process"].(map[string]any)["command"] != "bin/photo-plugin-xmp.exe" {
		t.Fatalf("archive [process].command not rewritten to .exe: %+v", arcManifest["process"])
	}

	srcRaw, err := os.ReadFile(filepath.Join(procDir, "plugin.toml"))
	if err != nil {
		t.Fatal(err)
	}
	srcManifest, err := DecodeManifestBytes(srcRaw)
	if err != nil {
		t.Fatal(err)
	}
	if srcManifest["process"].(map[string]any)["command"] != "bin/photo-plugin-xmp" {
		t.Fatalf("source [process].command mutated")
	}
	srcFiles, _ := toMapSlice(srcManifest["files"])
	if len(srcFiles) != 1 || srcFiles[0]["path"] != "data.json" {
		t.Fatalf("--write-manifest leaked external binary: %+v", srcFiles)
	}
}

func TestPackDirRootScriptAndPathCommand(t *testing.T) {
	tmp := t.TempDir()
	scriptDir := filepath.Join(tmp, "mock-root-script")
	if err := os.MkdirAll(filepath.Join(scriptDir, "__pycache__"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(scriptDir, ".git"), 0o755); err != nil {
		t.Fatal(err)
	}
	_ = os.WriteFile(filepath.Join(scriptDir, "plugin.py"), []byte("#!/usr/bin/env python3\nprint('hi')\n"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, "__pycache__", "plugin.cpython-314.pyc"), []byte("PYC"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, "junk.pyc"), []byte("PYC"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, ".DS_Store"), []byte("DS"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, "Thumbs.db"), []byte("THUMBS"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, ".git", "HEAD"), []byte("ref: refs/heads/main\n"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, "old.pp"), []byte("OLD_PP"), 0o644)
	_ = os.WriteFile(filepath.Join(scriptDir, "plugin.toml"), []byte(`schema = 1
id = "org.example.rootscript"
name = "Root Script Self-Test"
version = "0.1.0"
category = "recognition"
vendor = "Pitta Test"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
targets = ["desktop"]

[process]
command = "plugin.py"

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
`), 0o644)

	outDir := filepath.Join(tmp, "out")
	arc, err := PackDir(PackDirOptions{PluginDir: scriptDir, OutDir: outDir, WriteManifest: true})
	if err != nil {
		t.Fatal(err)
	}
	entries := readZipMap(t, arc)
	if len(entries) != 2 {
		t.Fatalf("expected only plugin.toml & plugin.py, got %d entries", len(entries))
	}
	assertZipExecBit(t, entries["plugin.py"].file, true)
	if err := VerifyTarget(scriptDir); err != nil {
		t.Fatalf("VerifyTarget dir failed: %v", err)
	}

	// Real SDK process-vision example must pack cleanly if present
	tplDir := DefaultTemplatesDir()
	sdkProc := filepath.Join(filepath.Dir(tplDir), "desktop", "sdk", "examples", "process-vision")
	if isRegularOrSymlinkFile(filepath.Join(sdkProc, "plugin.toml")) {
		sdkArc, err := PackDir(PackDirOptions{PluginDir: sdkProc, OutDir: outDir})
		if err != nil {
			t.Fatalf("pack sdk process-vision failed: %v", err)
		}
		sdkEntries := readZipMap(t, sdkArc)
		assertZipExecBit(t, sdkEntries["plugin.py"].file, true)
	}

	// PATH command should pack without crashing
	if _, err := exec.LookPath("sh"); err == nil {
		pathDir := filepath.Join(tmp, "mock-path-cmd")
		_ = os.MkdirAll(pathDir, 0o755)
		_ = os.WriteFile(filepath.Join(pathDir, "runner.sh"), []byte("echo ok\n"), 0o644)
		_ = os.WriteFile(filepath.Join(pathDir, "plugin.toml"), []byte(`schema = 1
id = "org.example.pathcmd"
name = "PATH Command Self-Test"
version = "0.1.0"
category = "recognition"
vendor = "Pitta Test"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true
targets = ["desktop"]

[process]
command = "sh"
args = ["runner.sh"]

[[extensions]]
point = "recognize.taxon_index"
driver = "process"
`), 0o644)
		if _, err := PackDir(PackDirOptions{PluginDir: pathDir, OutDir: outDir}); err != nil {
			t.Fatalf("PATH command PackDir failed: %v", err)
		}
	}
}

func TestScanPluginBinariesDirPreferExe(t *testing.T) {
	scanDir := t.TempDir()
	_ = os.WriteFile(filepath.Join(scanDir, "photo-plugin-xmp"), []byte("ELF"), 0o644)
	_ = os.WriteFile(filepath.Join(scanDir, "photo-plugin-xmp.exe"), []byte("MZ"), 0o644)

	winMap := make(map[string]string)
	ScanPluginBinariesDir(scanDir, winMap, true)
	if filepath.Base(winMap["photo-plugin-xmp"]) != "photo-plugin-xmp.exe" {
		t.Fatalf("expected .exe when preferExe=true, got %s", winMap["photo-plugin-xmp"])
	}

	unixMap := make(map[string]string)
	ScanPluginBinariesDir(scanDir, unixMap, false)
	if filepath.Base(unixMap["photo-plugin-xmp"]) != "photo-plugin-xmp" {
		t.Fatalf("expected non-.exe when preferExe=false, got %s", unixMap["photo-plugin-xmp"])
	}
}

func TestPackOfficialStageAndBundle(t *testing.T) {
	tmp := t.TempDir()
	modelsDir := filepath.Join(tmp, "models")
	taxonDir := filepath.Join(tmp, "taxon")
	_ = os.MkdirAll(modelsDir, 0o755)
	_ = os.MkdirAll(taxonDir, 0o755)

	for _, name := range []string{
		"org_det.onnx",
		"bird_det.onnx",
		"birdtrace.onnx",
		"bioclip25h_visual_int8.onnx",
		"scunet_color_real_psnr.onnx",
		"scunet_color_real_psnr.onnx.data",
	} {
		_ = os.WriteFile(filepath.Join(modelsDir, name), bytes.Repeat([]byte("DUMMY_"+name+"_"), 64), 0o644)
	}
	_ = os.WriteFile(filepath.Join(taxonDir, "birdtrace_map.json"), []byte("{\"schema\": 1}\n"), 0o644)
	_ = os.WriteFile(filepath.Join(taxonDir, "txt_emb_bioclip-2.5.npy"), append([]byte("\x93NUMPY"), make([]byte, 128)...), 0o644)
	_ = os.WriteFile(filepath.Join(taxonDir, "txt_emb_bioclip-2.5.json"), []byte("[]\n"), 0o644)
	_ = os.WriteFile(filepath.Join(taxonDir, "VERSION"), []byte("{\"schema\": 1, \"dim\": 1024, \"labels\": 1}\n"), 0o644)

	fakeVision := filepath.Join(tmp, "photo-plugin-vision")
	fakeVisionBytes := append([]byte("\x7fELF"), bytes.Repeat([]byte("FAKE_VISION_PLUGIN_BINARY_"), 64)...)
	_ = os.WriteFile(fakeVision, fakeVisionBytes, 0o755)
	fakeTools := filepath.Join(tmp, "photo-plugin-tools")
	_ = os.WriteFile(fakeTools, bytes.Repeat([]byte("FAKE_TOOLS_PLUGIN_BINARY_"), 64), 0o755)
	fakeBizBins := make(map[string]string)
	for _, stem := range BusinessPluginBinaryStems {
		p := filepath.Join(tmp, stem)
		_ = os.WriteFile(p, bytes.Repeat([]byte("FAKE_PLUGIN_BINARY_"), 64), 0o755)
		fakeBizBins[stem] = p
	}
	wbPath := filepath.Join(tmp, "photo-plugin-recognition-workbench")
	_ = os.WriteFile(wbPath, bytes.Repeat([]byte("FAKE_WORKBENCH_BINARY_"), 64), 0o755)
	fakeBizBins["photo-plugin-recognition-workbench"] = wbPath

	// Missing vision binary must fail fast
	if _, err := PackOfficial(PackOfficialOptions{
		ModelsDir: modelsDir,
		TaxonDir:  taxonDir,
		OutDir:    filepath.Join(tmp, "official-missing-vision"),
		Mirrors:   []string{"https://example.test/pitta/"},
	}); err == nil {
		t.Fatalf("PackOfficial must fail when vision binary is omitted")
	}

	officialOut := filepath.Join(tmp, "official-out")
	regPath, err := PackOfficial(PackOfficialOptions{
		ModelsDir:          modelsDir,
		TaxonDir:           taxonDir,
		OutDir:             officialOut,
		Mirrors:            []string{"https://example.test/pitta/"},
		VisionPluginBinary: fakeVision,
		ToolsPluginBinary:  fakeTools,
		PluginBinaries:     fakeBizBins,
	})
	if err != nil {
		t.Fatalf("PackOfficial failed: %v", err)
	}
	regBytes, err := os.ReadFile(regPath)
	if err != nil {
		t.Fatal(err)
	}
	var reg struct {
		Schema  int      `json:"schema"`
		Mirrors []string `json:"mirrors"`
		Bundles []struct {
			ID string `json:"id"`
		} `json:"bundles"`
		Plugins []struct {
			ID       string `json:"id"`
			Releases []struct {
				Archive   string `json:"archive"`
				SizeBytes int64  `json:"sizeBytes"`
				SHA256    string `json:"sha256"`
				Files     []struct {
					Path      string `json:"path"`
					SizeBytes int64  `json:"sizeBytes"`
					SHA256    string `json:"sha256"`
				} `json:"files"`
			} `json:"releases"`
		} `json:"plugins"`
	}
	if err := json.Unmarshal(regBytes, &reg); err != nil {
		t.Fatal(err)
	}
	if reg.Schema != 1 || len(reg.Bundles) != 3 || len(reg.Plugins) != 6 {
		t.Fatalf("unexpected registry schema/counts: schema=%d bundles=%d plugins=%d", reg.Schema, len(reg.Bundles), len(reg.Plugins))
	}
	var bundlePPs []string
	for _, p := range reg.Plugins {
		rel0 := p.Releases[0]
		arc := filepath.Join(officialOut, rel0.Archive)
		if err := VerifyTarget(arc); err != nil {
			t.Fatalf("VerifyTarget official %s failed: %v", arc, err)
		}
		sz, dg, err := SHA256File(arc)
		if err != nil || sz != rel0.SizeBytes || dg != rel0.SHA256 {
			t.Fatalf("registry release mismatch for %s", rel0.Archive)
		}
		if p.ID == "pitta.detector.bird" || p.ID == "pitta.classifier.birdtrace" || p.ID == "pitta.recognition.workbench" {
			bundlePPs = append(bundlePPs, arc)
		}
	}

	// Bundle .ppb pack + verify
	ppbPath, err := PackBundle(PackBundleOptions{
		OutPath:       filepath.Join(tmp, "out-bundle", "pitta.bundle.birding-1.0.0.ppb"),
		BundleID:      "bundle.birding",
		BundleName:    "观鸟专精套装",
		BundleVersion: "1.0.0",
		BundleSummary: "test bundle",
		PluginPPs:     bundlePPs,
	})
	if err != nil {
		t.Fatalf("PackBundle failed: %v", err)
	}
	if err := VerifyTarget(ppbPath); err != nil {
		t.Fatalf("VerifyTarget .ppb failed: %v", err)
	}

	// Stage core, bird, full + verify every staged plugin dir
	for _, tc := range []struct {
		profile string
		want    int
	}{
		{"core", 13},
		{"bird", 16},
		{"full", 18},
	} {
		outPlugins := filepath.Join(tmp, "stage-"+tc.profile, "plugins")
		dirs, err := StagePreinstalled(StageOptions{
			Profile:            tc.profile,
			ModelsDir:          modelsDir,
			TaxonDir:           taxonDir,
			OutPluginsDir:      outPlugins,
			VisionPluginBinary: fakeVision,
			ToolsPluginBinary:  fakeTools,
			PluginBinaries:     fakeBizBins,
		})
		if err != nil {
			t.Fatalf("StagePreinstalled profile=%s failed: %v", tc.profile, err)
		}
		if len(dirs) != tc.want {
			t.Fatalf("profile=%s staged %d dirs, want %d", tc.profile, len(dirs), tc.want)
		}
		for _, d := range dirs {
			if err := VerifyTarget(d); err != nil {
				t.Fatalf("VerifyTarget staged dir %s failed: %v", d, err)
			}
		}
	}

	// Windows .exe staging keeps .exe suffix on binary and [process].command
	fakeVisionExe := filepath.Join(tmp, "photo-plugin-vision.exe")
	_ = os.WriteFile(fakeVisionExe, []byte("MZ_VISION"), 0o644)
	fakeToolsExe := filepath.Join(tmp, "photo-plugin-tools.exe")
	_ = os.WriteFile(fakeToolsExe, []byte("MZ_TOOLS"), 0o644)
	fakeBizExes := make(map[string]string)
	for _, stem := range BusinessPluginBinaryStems {
		p := filepath.Join(tmp, stem+".exe")
		_ = os.WriteFile(p, []byte("MZ_BIZ"), 0o644)
		fakeBizExes[stem] = p
	}
	wbExe := filepath.Join(tmp, "photo-plugin-recognition-workbench.exe")
	_ = os.WriteFile(wbExe, []byte("MZ_WORKBENCH"), 0o644)
	fakeBizExes["photo-plugin-recognition-workbench"] = wbExe
	exePlugins := filepath.Join(tmp, "stage-exe", "plugins")
	exeDirs, err := StagePreinstalled(StageOptions{
		Profile:            "full",
		ModelsDir:          modelsDir,
		TaxonDir:           taxonDir,
		OutPluginsDir:      exePlugins,
		VisionPluginBinary: fakeVisionExe,
		ToolsPluginBinary:  fakeToolsExe,
		PluginBinaries:     fakeBizExes,
	})
	if err != nil {
		t.Fatalf("StagePreinstalled Windows .exe failed: %v", err)
	}
	for _, d := range exeDirs {
		if err := VerifyTarget(d); err != nil {
			t.Fatalf("VerifyTarget exe staged %s failed: %v", d, err)
		}
		pid := filepath.Base(d)
		raw, _ := os.ReadFile(filepath.Join(d, "plugin.toml"))
		m, _ := DecodeManifestBytes(raw)
		cmd := manifestProcessCommandRel(m)
		if !strings.HasSuffix(cmd, ".exe") {
			t.Fatalf("%s expected .exe command, got %q", pid, cmd)
		}
		if runtime.GOOS != "windows" {
			if st, err := os.Stat(filepath.Join(d, filepath.FromSlash(cmd))); err != nil || st.Mode().Perm()&fs.FileMode(0o111) == 0 {
				t.Fatalf("%s staged binary missing or not marked executable: %v", pid, err)
			}
		}
	}
}

func TestInitPluginPackVerifyAndTamperDetection(t *testing.T) {
	tmp := t.TempDir()
	plugDir := filepath.Join(tmp, "field-helper")
	if err := InitPlugin(InitOptions{
		Dir:      plugDir,
		PluginID: "org.example.field-helper",
		Name:     "Field Helper",
		Version:  "0.2.0",
		Category: "view",
	}); err != nil {
		t.Fatalf("InitPlugin failed: %v", err)
	}
	if err := VerifyTarget(plugDir); err != nil {
		t.Fatalf("VerifyTarget after init failed: %v", err)
	}
	arc, err := PackDir(PackDirOptions{
		PluginDir: plugDir,
		OutDir:    filepath.Join(tmp, "dist"),
	})
	if err != nil {
		t.Fatalf("PackDir init dir failed: %v", err)
	}
	if err := VerifyTarget(arc); err != nil {
		t.Fatalf("VerifyTarget packed init archive failed: %v", err)
	}

	// Tamper payload file in plugin dir and confirm VerifyTarget rejects it
	if err := os.WriteFile(filepath.Join(plugDir, "ui_tree.json"), []byte(`{"tampered":true}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := VerifyTarget(plugDir); err == nil {
		t.Fatalf("VerifyTarget must reject tampered payload file")
	}
}
