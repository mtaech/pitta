package main

import (
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
)

const (
	VisionPluginBinaryEnv    = "PITTA_VISION_PLUGIN_BINARY"
	VisionPluginBinaryRel    = "bin/photo-plugin-vision"
	VisionPluginBinaryWinRel = "bin/photo-plugin-vision.exe"
	ToolsPluginBinaryEnv     = "PITTA_TOOLS_PLUGIN_BINARY"
	ToolsPluginBinaryRel     = "bin/photo-plugin-tools"
	ToolsPluginBinaryWinRel  = "bin/photo-plugin-tools.exe"
	ProcessTemplateFile      = "plugin-process.toml"
)

var DefaultMirrors = []string{
	"https://github.com/mtaech/nest/releases/download/models-v1/",
}

var AllProfiles = []string{"core", "bird", "full"}

var ProcessTemplatePluginIDs = map[string]bool{
	"pitta.detector.bird":         true,
	"pitta.detector.general":      true,
	"pitta.classifier.birdtrace":  true,
	"pitta.classifier.bioclip25":  true,
	"pitta.enhance.scunet-psnr":   true,
}

var OfficialBusinessPluginIDs = []string{
	"pitta.bundled.birding-atlas",
	"pitta.bundled.footprint-map",
	"pitta.bundled.birding-records",
	"pitta.bundled.smart-cull",
	"pitta.bundled.bird-pose-tagger",
	"pitta.bundled.duplicates",
	"pitta.bundled.export-studio",
	"pitta.bundled.xmp-interop",
	"pitta.bundled.archive-ingest",
	"pitta.bundled.nest-sync",
	"pitta.bundled.multimodal-media",
	"pitta.bundled.birdreport-sync",
	"pitta.bundled.ebird-sync",
}

var BusinessPluginBinaryStems = map[string]string{
	"pitta.bundled.xmp-interop":     "photo-plugin-xmp",
	"pitta.bundled.birding-records": "photo-plugin-records",
	"pitta.bundled.export-studio":   "photo-plugin-studio",
	"pitta.bundled.archive-ingest":  "photo-plugin-archive",
	"pitta.bundled.footprint-map":   "photo-plugin-footprint",
	"pitta.bundled.birdreport-sync": "photo-plugin-birdreport",
	"pitta.bundled.ebird-sync":      "photo-plugin-ebird",
	"pitta.bundled.birding-atlas":   "photo-plugin-atlas",
}

var BusinessVisionPluginIDs = map[string]bool{
	"pitta.bundled.bird-pose-tagger": true,
}

var BusinessToolsPluginIDs = map[string]bool{
	"pitta.bundled.duplicates":       true,
	"pitta.bundled.nest-sync":        true,
	"pitta.bundled.smart-cull":       true,
	"pitta.bundled.multimodal-media": true,
}

var BusinessStaticAssets = map[string][]string{
	"pitta.bundled.export-studio": {
		"templates/classic_bottom.json",
		"templates/corner_watermark.json",
		"templates/darkroom_gallery.json",
		"templates/minimal_polaroid.json",
	},
	"pitta.bundled.footprint-map": {"china_map.png", "map_layer.geojson"},
}

type AssetRef struct {
	SourceRoot string // "models" | "taxon" | "templates"
	SrcRelPath string
	DstRelPath string
}

type OfficialPluginSpec struct {
	PluginID               string
	Profiles               []string
	ManifestTemplate       map[string]any
	RequiredAssets         []AssetRef
	OptionalAssets         []AssetRef
	OptionalInPackOfficial bool
	NeedsVisionBinary      bool
	NeedsToolsBinary       bool
	BinaryStem             string
}

func (s *OfficialPluginSpec) HasProfile(profile string) bool {
	for _, p := range s.Profiles {
		if p == profile {
			return true
		}
	}
	return false
}

// DefaultTemplatesDir locates the repo-root `external-plugins` directory from CWD or executable ancestors.
func DefaultTemplatesDir() string {
	var starts []string
	if wd, err := os.Getwd(); err == nil && wd != "" {
		starts = append(starts, wd)
	}
	if exe, err := os.Executable(); err == nil && exe != "" {
		starts = append(starts, filepath.Dir(exe))
	}
	for _, start := range starts {
		cur := start
		for i := 0; i < 8; i++ {
			cand := filepath.Join(cur, "external-plugins")
			if st, err := os.Stat(cand); err == nil && st.IsDir() {
				return cand
			}
			parent := filepath.Dir(cur)
			if parent == cur {
				break
			}
			cur = parent
		}
	}
	return "external-plugins"
}

// DefaultExternalPluginsDir resolves PITTA_PLUGINS_DIR or the platform user plugin directory if it exists.
func DefaultExternalPluginsDir() string {
	if env := os.Getenv("PITTA_PLUGINS_DIR"); env != "" {
		if st, err := os.Stat(env); err == nil && st.IsDir() {
			return env
		}
		return ""
	}
	home, _ := os.UserHomeDir()
	var cand string
	switch runtime.GOOS {
	case "windows":
		if localApp := os.Getenv("LOCALAPPDATA"); localApp != "" {
			cand = filepath.Join(localApp, "pitta", "plugins")
		} else if home != "" {
			cand = filepath.Join(home, "AppData", "Local", "pitta", "plugins")
		}
	case "darwin":
		if home != "" {
			cand = filepath.Join(home, "Library", "Application Support", "pitta", "plugins")
		}
	default:
		if xdg := os.Getenv("XDG_DATA_HOME"); xdg != "" {
			cand = filepath.Join(xdg, "pitta", "plugins")
		} else if home != "" {
			cand = filepath.Join(home, ".local", "share", "pitta", "plugins")
		}
	}
	if cand != "" {
		if st, err := os.Stat(cand); err == nil && st.IsDir() {
			return cand
		}
	}
	return ""
}

func ResolveVisionBinaryRel(visionBin string) string {
	if visionBin != "" && strings.HasSuffix(strings.ToLower(filepath.Base(visionBin)), ".exe") {
		return VisionPluginBinaryWinRel
	}
	return VisionPluginBinaryRel
}

func ResolveToolsBinaryRel(toolsBin string) string {
	if toolsBin != "" && strings.HasSuffix(strings.ToLower(filepath.Base(toolsBin)), ".exe") {
		return ToolsPluginBinaryWinRel
	}
	return ToolsPluginBinaryRel
}

func PluginBinaryRel(stem string, binPath string) string {
	if binPath != "" && strings.HasSuffix(strings.ToLower(filepath.Base(binPath)), ".exe") {
		return "bin/" + stem + ".exe"
	}
	return "bin/" + stem
}

func BusinessPluginBinaryRel(pluginID string, exe bool) string {
	if BusinessVisionPluginIDs[pluginID] {
		if exe {
			return VisionPluginBinaryWinRel
		}
		return VisionPluginBinaryRel
	}
	if BusinessToolsPluginIDs[pluginID] {
		if exe {
			return ToolsPluginBinaryWinRel
		}
		return ToolsPluginBinaryRel
	}
	stem := BusinessPluginBinaryStems[pluginID]
	if exe {
		return "bin/" + stem + ".exe"
	}
	return "bin/" + stem
}

func isRegularOrSymlinkFile(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir()
}

func ensureUnixExecutable(filePath string) error {
	if runtime.GOOS == "windows" {
		return nil
	}
	st, err := os.Stat(filePath)
	if err != nil {
		return err
	}
	return os.Chmod(filePath, st.Mode().Perm()|0o111)
}

func validateVisionPluginBinary(visionBin string) error {
	if visionBin != "" && !isRegularOrSymlinkFile(visionBin) {
		return fmt.Errorf("vision plugin binary not found: %s", visionBin)
	}
	return nil
}

func loadProcessTemplateManifest(templatesDir string, pluginID string, binaryRel string) (map[string]any, error) {
	processPath := filepath.Join(templatesDir, pluginID, ProcessTemplateFile)
	manifestPath := processPath
	if !isRegularOrSymlinkFile(processPath) {
		manifestPath = filepath.Join(templatesDir, pluginID, "plugin.toml")
	}
	manifest, err := LoadManifestFile(manifestPath)
	if err != nil {
		return nil, err
	}
	proc, ok := manifest["process"].(map[string]any)
	if !ok {
		return nil, fmt.Errorf("process template for %s missing [process] table", pluginID)
	}
	proc["command"] = binaryRel
	return manifest, nil
}

// BuildOfficialSpecs loads the 5 official AI/enhance plugin templates plus the weightless AI workbench from templatesDir.
func BuildOfficialSpecs(templatesDir string, visionBin string) ([]OfficialPluginSpec, error) {
	if templatesDir == "" {
		templatesDir = DefaultTemplatesDir()
	}
	binaryRel := ResolveVisionBinaryRel(visionBin)
	detGen, err := loadProcessTemplateManifest(templatesDir, "pitta.detector.general", binaryRel)
	if err != nil {
		return nil, err
	}
	detBird, err := loadProcessTemplateManifest(templatesDir, "pitta.detector.bird", binaryRel)
	if err != nil {
		return nil, err
	}
	bt, err := loadProcessTemplateManifest(templatesDir, "pitta.classifier.birdtrace", binaryRel)
	if err != nil {
		return nil, err
	}
	bio, err := loadProcessTemplateManifest(templatesDir, "pitta.classifier.bioclip25", binaryRel)
	if err != nil {
		return nil, err
	}
	scu, err := loadProcessTemplateManifest(templatesDir, "pitta.enhance.scunet-psnr", binaryRel)
	if err != nil {
		return nil, err
	}
	workbench, err := LoadManifestFile(filepath.Join(templatesDir, "pitta.recognition.workbench", "plugin.toml"))
	if err != nil {
		return nil, err
	}

	return []OfficialPluginSpec{
		{
			PluginID:         "pitta.detector.general",
			Profiles:         []string{"full"},
			ManifestTemplate: detGen,
			RequiredAssets: []AssetRef{
				{"models", "org_det.onnx", "org_det.onnx"},
				{"templates", filepath.Join("pitta.detector.general", "class_map.json"), "class_map.json"},
			},
			NeedsVisionBinary: true,
		},
		{
			PluginID:         "pitta.detector.bird",
			Profiles:         []string{"bird", "full"},
			ManifestTemplate: detBird,
			RequiredAssets: []AssetRef{
				{"models", "bird_det.onnx", "bird_det.onnx"},
				{"templates", filepath.Join("pitta.detector.bird", "class_map.json"), "class_map.json"},
			},
			NeedsVisionBinary: true,
		},
		{
			PluginID:         "pitta.classifier.birdtrace",
			Profiles:         []string{"bird", "full"},
			ManifestTemplate: bt,
			RequiredAssets: []AssetRef{
				{"models", "birdtrace.onnx", "birdtrace.onnx"},
				{"taxon", "birdtrace_map.json", "birdtrace_map.json"},
			},
			NeedsVisionBinary: true,
		},
		{
			PluginID:         "pitta.classifier.bioclip25",
			Profiles:         []string{"full"},
			ManifestTemplate: bio,
			RequiredAssets: []AssetRef{
				{"models", "bioclip25h_visual_int8.onnx", "bioclip25h_visual_int8.onnx"},
				{"taxon", "txt_emb_bioclip-2.5.npy", "txt_emb_bioclip-2.5.npy"},
				{"taxon", "txt_emb_bioclip-2.5.json", "txt_emb_bioclip-2.5.json"},
				{"taxon", "VERSION", "VERSION"},
			},
			OptionalAssets: []AssetRef{
				{"models", "bif_prototypes.json", "bif_prototypes.json"},
				{"models", "semantic_prototypes.json", "semantic_prototypes.json"},
			},
			NeedsVisionBinary: true,
		},
		{
			PluginID:               "pitta.enhance.scunet-psnr",
			Profiles:               nil,
			OptionalInPackOfficial: true,
			ManifestTemplate:       scu,
			RequiredAssets: []AssetRef{
				{"models", "scunet_color_real_psnr.onnx", "scunet_color_real_psnr.onnx"},
				{"models", "scunet_color_real_psnr.onnx.data", "scunet_color_real_psnr.onnx.data"},
			},
			NeedsVisionBinary: true,
		},
		{
			PluginID:         "pitta.recognition.workbench",
			Profiles:         []string{"bird", "full"},
			ManifestTemplate: workbench,
			BinaryStem:       "photo-plugin-recognition-workbench",
		},
	}, nil
}

// BuildBusinessSpecs loads the 13 official business plugin manifests from templatesDir.
func BuildBusinessSpecs(templatesDir string) ([]OfficialPluginSpec, error) {
	if templatesDir == "" {
		templatesDir = DefaultTemplatesDir()
	}
	specs := make([]OfficialPluginSpec, 0, len(OfficialBusinessPluginIDs))
	for _, pid := range OfficialBusinessPluginIDs {
		manifest, err := LoadManifestFile(filepath.Join(templatesDir, pid, "plugin.toml"))
		if err != nil {
			return nil, err
		}
		specs = append(specs, OfficialPluginSpec{
			PluginID:          pid,
			Profiles:          AllProfiles,
			ManifestTemplate:  manifest,
			NeedsVisionBinary: BusinessVisionPluginIDs[pid],
			NeedsToolsBinary:  BusinessToolsPluginIDs[pid],
			BinaryStem:        BusinessPluginBinaryStems[pid],
		})
	}
	return specs, nil
}

func isOfficialBusinessID(pid string) bool {
	for _, id := range OfficialBusinessPluginIDs {
		if id == pid {
			return true
		}
	}
	return false
}

// ScanPluginBinariesDir discovers per-plugin binaries by stem, preferring .exe when preferExe is true.
func ScanPluginBinariesDir(binariesDir string, out map[string]string, preferExe bool) {
	stemsMap := make(map[string]bool, len(BusinessPluginBinaryStems)+1)
	for _, s := range BusinessPluginBinaryStems {
		stemsMap[s] = true
	}
	stemsMap["photo-plugin-recognition-workbench"] = true
	stems := make([]string, 0, len(stemsMap))
	for s := range stemsMap {
		stems = append(stems, s)
	}
	sort.Strings(stems)

	for _, stem := range stems {
		if out[stem] != "" {
			continue
		}
		cands := []string{stem, stem + ".exe"}
		if preferExe {
			cands = []string{stem + ".exe", stem}
		}
		for _, name := range cands {
			cand := filepath.Join(binariesDir, name)
			if isRegularOrSymlinkFile(cand) {
				out[stem] = cand
				break
			}
		}
	}
}

// ResolveSpecAssets resolves required assets, optional assets, static template assets, and process binaries.
func ResolveSpecAssets(
	spec OfficialPluginSpec,
	modelsDir string,
	taxonDir string,
	externalPluginsDir string,
	templatesDir string,
	visionBin string,
	toolsBin string,
	pluginBinaries map[string]string,
) ([]PayloadFile, []string, error) {
	if templatesDir == "" {
		templatesDir = DefaultTemplatesDir()
	}
	var resolved []PayloadFile
	var missing []string

	lookup := func(srcRoot, srcRel, dstRel string) (string, error) {
		if externalPluginsDir != "" {
			extCand := filepath.Join(externalPluginsDir, spec.PluginID, filepath.FromSlash(dstRel))
			if isRegularOrSymlinkFile(extCand) {
				return extCand, nil
			}
		}
		var base string
		switch srcRoot {
		case "models":
			base = modelsDir
		case "taxon":
			base = taxonDir
		case "templates":
			base = templatesDir
		default:
			return "", fmt.Errorf("unsupported asset source_root: %q", srcRoot)
		}
		return filepath.Join(base, srcRel), nil
	}

	for _, a := range spec.RequiredAssets {
		cand, err := lookup(a.SourceRoot, a.SrcRelPath, a.DstRelPath)
		if err != nil {
			return nil, nil, err
		}
		if isRegularOrSymlinkFile(cand) {
			resolved = append(resolved, PayloadFile{AbsPath: cand, RelPosix: a.DstRelPath})
		} else {
			missing = append(missing, fmt.Sprintf("%s/%s (%s)", a.SourceRoot, a.SrcRelPath, cand))
		}
	}

	for _, a := range spec.OptionalAssets {
		cand, err := lookup(a.SourceRoot, a.SrcRelPath, a.DstRelPath)
		if err != nil {
			return nil, nil, err
		}
		if isRegularOrSymlinkFile(cand) {
			resolved = append(resolved, PayloadFile{AbsPath: cand, RelPosix: a.DstRelPath})
		}
	}

	if isOfficialBusinessID(spec.PluginID) {
		pdir := filepath.Join(templatesDir, spec.PluginID)
		if st, err := os.Stat(pdir); err == nil && st.IsDir() {
			existing := make(map[string]bool, len(resolved))
			for _, pf := range resolved {
				existing[pf.RelPosix] = true
			}
			err := filepath.WalkDir(pdir, func(abs string, d fs.DirEntry, walkErr error) error {
				if walkErr != nil {
					return walkErr
				}
				if d.IsDir() {
					if abs != pdir {
						name := d.Name()
						if name == "src" || name == "bin" || name == "target" || name == "__pycache__" || strings.HasPrefix(name, ".git") {
							return filepath.SkipDir
						}
					}
					return nil
				}
				relOS, err := filepath.Rel(pdir, abs)
				if err != nil {
					return err
				}
				relPosix := filepath.ToSlash(relOS)
				if IsIgnoredPayloadRel(relPosix, true) {
					return nil
				}
				if !existing[relPosix] {
					resolved = append(resolved, PayloadFile{AbsPath: abs, RelPosix: relPosix})
					existing[relPosix] = true
				}
				return nil
			})
			if err != nil {
				return nil, nil, err
			}
		}
	}

	if spec.NeedsVisionBinary {
		if visionBin == "" {
			missing = append(missing, "vision-plugin-binary (not provided)")
		} else if !isRegularOrSymlinkFile(visionBin) {
			missing = append(missing, fmt.Sprintf("vision-plugin-binary (%s)", visionBin))
		} else {
			resolved = append(resolved, PayloadFile{AbsPath: visionBin, RelPosix: ResolveVisionBinaryRel(visionBin)})
		}
	}

	if spec.NeedsToolsBinary {
		if toolsBin == "" {
			missing = append(missing, "tools-plugin-binary (not provided)")
		} else if !isRegularOrSymlinkFile(toolsBin) {
			missing = append(missing, fmt.Sprintf("tools-plugin-binary (%s)", toolsBin))
		} else {
			resolved = append(resolved, PayloadFile{AbsPath: toolsBin, RelPosix: ResolveToolsBinaryRel(toolsBin)})
		}
	}

	if spec.BinaryStem != "" {
		stem := spec.BinaryStem
		cand := ""
		if pluginBinaries != nil {
			cand = pluginBinaries[stem]
			if cand == "" {
				cand = pluginBinaries[spec.PluginID]
			}
		}
		if cand == "" {
			missing = append(missing, fmt.Sprintf("plugin binary for %s (not provided)", stem))
		} else if !isRegularOrSymlinkFile(cand) {
			missing = append(missing, fmt.Sprintf("plugin binary for %s (%s)", stem, cand))
		} else {
			resolved = append(resolved, PayloadFile{AbsPath: cand, RelPosix: PluginBinaryRel(stem, cand)})
		}
	}

	sort.Slice(resolved, func(i, j int) bool {
		return resolved[i].RelPosix < resolved[j].RelPosix
	})
	return resolved, missing, nil
}

// ResolveProcessBinaryForDir locates an external binary required by a single plugin's [process].command.
func ResolveProcessBinaryForDir(
	pluginDir string,
	manifest map[string]any,
	toolsBin string,
	visionBin string,
	pluginBinaries map[string]string,
) (PayloadFile, bool, error) {
	commandNorm := manifestProcessCommandRel(manifest)
	if commandNorm == "" {
		return PayloadFile{}, false, nil
	}
	if isRegularOrSymlinkFile(filepath.Join(pluginDir, filepath.FromSlash(commandNorm))) {
		return PayloadFile{}, false, nil
	}
	commandName := path.Base(commandNorm)
	if !strings.Contains(commandNorm, "/") && isRegularOrSymlinkFile(filepath.Join(pluginDir, "bin", commandName)) {
		return PayloadFile{}, false, nil
	}
	ext := path.Ext(commandName)
	stem := strings.TrimSuffix(commandName, ext)
	pluginID, _ := manifest["id"].(string)

	cand := ""
	switch stem {
	case "photo-plugin-tools":
		cand = toolsBin
	case "photo-plugin-vision":
		cand = visionBin
	}
	if cand == "" && pluginBinaries != nil {
		cand = pluginBinaries[stem]
		if cand == "" {
			cand = pluginBinaries[pluginID]
		}
	}
	if cand != "" {
		return PayloadFile{AbsPath: cand, RelPosix: PluginBinaryRel(stem, cand)}, true, nil
	}
	if !strings.Contains(commandNorm, "/") {
		if _, err := exec.LookPath(commandNorm); err == nil {
			return PayloadFile{}, false, nil
		}
	}
	return PayloadFile{}, false, fmt.Errorf(
		"plugin %q declares [process] %q but no matching binary was found; pass --plugin-binary %s=<path> (or --plugin-binaries-dir DIR, or --tools-plugin-binary / --vision-plugin-binary)",
		pluginID, commandNorm, stem,
	)
}
