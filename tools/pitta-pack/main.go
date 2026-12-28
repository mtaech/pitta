package main

import (
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
)

const cliVersion = "pitta-pack 0.1.0"

type multiFlag []string

func (m *multiFlag) String() string {
	return strings.Join(*m, ", ")
}

func (m *multiFlag) Set(val string) error {
	*m = append(*m, val)
	return nil
}

// parseFlagsAndPositionals parses flags even when positional arguments appear before flags.
func parseFlagsAndPositionals(fs *flag.FlagSet, args []string) ([]string, error) {
	var positionals []string
	cur := args
	for len(cur) > 0 {
		if err := fs.Parse(cur); err != nil {
			return nil, err
		}
		rest := fs.Args()
		if len(rest) == 0 {
			break
		}
		if rest[0] == "--" {
			positionals = append(positionals, rest[1:]...)
			break
		}
		positionals = append(positionals, rest[0])
		cur = rest[1:]
	}
	return positionals, nil
}

type binaryFlags struct {
	visionBinary      string
	toolsBinary       string
	pluginBinariesDir string
	pluginBinaryItems multiFlag
}

func (b *binaryFlags) register(fs *flag.FlagSet) {
	fs.StringVar(&b.visionBinary, "vision-plugin-binary", "", "path to photo-plugin-vision binary (defaults to $PITTA_VISION_PLUGIN_BINARY)")
	fs.StringVar(&b.toolsBinary, "tools-plugin-binary", "", "path to photo-plugin-tools binary (defaults to $PITTA_TOOLS_PLUGIN_BINARY)")
	fs.StringVar(&b.pluginBinariesDir, "plugin-binaries-dir", "", "directory searched for per-plugin binaries by stem (defaults to tools binary dir)")
	fs.Var(&b.pluginBinaryItems, "plugin-binary", "per-plugin process binary STEM=PATH (repeatable)")
}

func (b *binaryFlags) resolve() (string, string, map[string]string, error) {
	visionBin := b.visionBinary
	if visionBin == "" {
		visionBin = os.Getenv(VisionPluginBinaryEnv)
	}
	if visionBin != "" {
		abs, err := filepath.Abs(visionBin)
		if err != nil {
			return "", "", nil, err
		}
		if !isRegularOrSymlinkFile(abs) {
			return "", "", nil, fmt.Errorf("--vision-plugin-binary not found: %s", abs)
		}
		visionBin = abs
	}

	toolsBin := b.toolsBinary
	if toolsBin == "" {
		toolsBin = os.Getenv(ToolsPluginBinaryEnv)
	}
	if toolsBin != "" {
		abs, err := filepath.Abs(toolsBin)
		if err != nil {
			return "", "", nil, err
		}
		if !isRegularOrSymlinkFile(abs) {
			return "", "", nil, fmt.Errorf("--tools-plugin-binary not found: %s", abs)
		}
		toolsBin = abs
	}

	pluginBinaries := make(map[string]string)
	for _, item := range b.pluginBinaryItems {
		idx := strings.IndexByte(item, '=')
		if idx <= 0 || idx == len(item)-1 {
			return "", "", nil, fmt.Errorf("--plugin-binary expects STEM=PATH, got %q", item)
		}
		stem := strings.TrimSpace(item[:idx])
		rawPath := strings.TrimSpace(item[idx+1:])
		if stem == "" || rawPath == "" {
			return "", "", nil, fmt.Errorf("--plugin-binary expects STEM=PATH, got %q", item)
		}
		abs, err := filepath.Abs(rawPath)
		if err != nil {
			return "", "", nil, err
		}
		if !isRegularOrSymlinkFile(abs) {
			return "", "", nil, fmt.Errorf("--plugin-binary not found: %s", abs)
		}
		pluginBinaries[stem] = abs
	}

	binDir := b.pluginBinariesDir
	if binDir == "" && toolsBin != "" {
		binDir = filepath.Dir(toolsBin)
	}
	if binDir != "" {
		abs, err := filepath.Abs(binDir)
		if err != nil {
			return "", "", nil, err
		}
		preferExe := runtime.GOOS == "windows" ||
			strings.HasSuffix(strings.ToLower(visionBin), ".exe") ||
			strings.HasSuffix(strings.ToLower(toolsBin), ".exe")
		ScanPluginBinariesDir(abs, pluginBinaries, preferExe)
	}

	return visionBin, toolsBin, pluginBinaries, nil
}

func absIfSet(p string) (string, error) {
	if p == "" {
		return "", nil
	}
	return filepath.Abs(p)
}

func printUsage() {
	fmt.Fprintln(os.Stderr, `pitta-pack - Pitta plugin packaging, staging & verification CLI

Usage:
  pitta-pack <command> [flags]

Commands:
  pack       Package a single plugin directory into <id>-<version>.pp
  extension  Build and sign an nsh extension package (.nshpkg) with metadata sidecar
  official   Package official AI/taxon plugins and generate registry.json
  stage      Stage preinstalled plugins/<id>/ directories (core|bird|full)
  bundle     Combine multiple .pp archives into one .ppb bundle
  verify     Validate plugin.toml / ppb.toml / .pp / .ppb, or verify .nshpkg via nsh
  init       Scaffold a starter declarative plugin directory

Run 'pitta-pack <command> --help' for command-specific flags.`)
}

func run(args []string) error {
	if len(args) == 0 {
		printUsage()
		return errors.New("missing subcommand")
	}
	sub := args[0]
	rest := args[1:]

	switch sub {
	case "-h", "--help", "help":
		printUsage()
		return nil
	case "-v", "--version", "version":
		fmt.Println(cliVersion)
		return nil
	case "pack":
		fs := flag.NewFlagSet("pack", flag.ContinueOnError)
		var dirFlag, outDir string
		var writeManifest bool
		var bf binaryFlags
		fs.StringVar(&dirFlag, "dir", "", "plugin directory containing plugin.toml (also accepted as positional arg)")
		fs.StringVar(&outDir, "out", "", "output directory (required)")
		fs.BoolVar(&writeManifest, "write-manifest", false, "update source plugin.toml with computed [[files]] hashes")
		bf.register(fs)
		pos, err := parseFlagsAndPositionals(fs, rest)
		if err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		if dirFlag == "" && len(pos) > 0 {
			dirFlag = pos[0]
		}
		if dirFlag == "" || outDir == "" {
			return fmt.Errorf("pack requires <dir> (or --dir) and --out <dir>")
		}
		dirAbs, err := filepath.Abs(dirFlag)
		if err != nil {
			return err
		}
		outAbs, err := filepath.Abs(outDir)
		if err != nil {
			return err
		}
		visionBin, toolsBin, pluginBinaries, err := bf.resolve()
		if err != nil {
			return err
		}
		_, err = PackDir(PackDirOptions{
			PluginDir:          dirAbs,
			OutDir:             outAbs,
			WriteManifest:      writeManifest,
			ToolsPluginBinary:  toolsBin,
			VisionPluginBinary: visionBin,
			PluginBinaries:     pluginBinaries,
		})
		return err

	case "official":
		fs := flag.NewFlagSet("official", flag.ContinueOnError)
		var modelsDir, taxonDir, outDir, extDir, tplDir string
		var allowMissing bool
		var mirrors multiFlag
		var bf binaryFlags
		fs.StringVar(&modelsDir, "models-dir", "", "path to models/ directory (required)")
		fs.StringVar(&taxonDir, "taxon-dir", "", "path to data/taxon/ directory (required)")
		fs.StringVar(&outDir, "out", "", "output directory (required)")
		fs.StringVar(&extDir, "external-plugins-dir", "", "optional installed external plugins dir")
		fs.StringVar(&tplDir, "templates-dir", "", "optional templates dir (defaults to repo external-plugins/)")
		fs.BoolVar(&allowMissing, "allow-missing", false, "skip official plugins with missing assets")
		fs.Var(&mirrors, "mirror-url", "mirror base URL for registry.json (repeatable)")
		bf.register(fs)
		if _, err := parseFlagsAndPositionals(fs, rest); err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		if modelsDir == "" || taxonDir == "" || outDir == "" {
			return fmt.Errorf("official requires --models-dir, --taxon-dir, and --out")
		}
		modelsAbs, err := filepath.Abs(modelsDir)
		if err != nil {
			return err
		}
		taxonAbs, err := filepath.Abs(taxonDir)
		if err != nil {
			return err
		}
		outAbs, err := filepath.Abs(outDir)
		if err != nil {
			return err
		}
		extAbs, err := absIfSet(extDir)
		if err != nil {
			return err
		}
		if extAbs == "" {
			extAbs = DefaultExternalPluginsDir()
		}
		tplAbs, err := absIfSet(tplDir)
		if err != nil {
			return err
		}
		visionBin, toolsBin, pluginBinaries, err := bf.resolve()
		if err != nil {
			return err
		}
		_, err = PackOfficial(PackOfficialOptions{
			ModelsDir:          modelsAbs,
			TaxonDir:           taxonAbs,
			OutDir:             outAbs,
			Mirrors:            mirrors,
			AllowMissing:       allowMissing,
			ExternalPluginsDir: extAbs,
			TemplatesDir:       tplAbs,
			VisionPluginBinary: visionBin,
			ToolsPluginBinary:  toolsBin,
			PluginBinaries:     pluginBinaries,
		})
		return err

	case "stage":
		fs := flag.NewFlagSet("stage", flag.ContinueOnError)
		var profile, modelsDir, taxonDir, outDir, extDir, tplDir string
		var allowMissing bool
		var bf binaryFlags
		fs.StringVar(&profile, "profile", "", "release profile: core, bird, or full (required)")
		fs.StringVar(&modelsDir, "models-dir", "", "path to models/ directory (required for bird/full)")
		fs.StringVar(&taxonDir, "taxon-dir", "", "path to data/taxon/ directory (required for bird/full)")
		fs.StringVar(&outDir, "out", "", "output plugins/ directory (required)")
		fs.StringVar(&extDir, "external-plugins-dir", "", "optional installed external plugins dir")
		fs.StringVar(&tplDir, "templates-dir", "", "optional templates dir (defaults to repo external-plugins/)")
		fs.BoolVar(&allowMissing, "allow-missing", false, "skip plugins whose model/taxon assets are missing")
		bf.register(fs)
		if _, err := parseFlagsAndPositionals(fs, rest); err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		if profile == "" || outDir == "" || (profile != "core" && (modelsDir == "" || taxonDir == "")) {
			return fmt.Errorf("stage requires --profile and --out; bird/full also require --models-dir and --taxon-dir")
		}
		outAbs, err := filepath.Abs(outDir)
		if err != nil {
			return err
		}
		modelsAbs, err := absIfSet(modelsDir)
		if err != nil {
			return err
		}
		taxonAbs, err := absIfSet(taxonDir)
		if err != nil {
			return err
		}
		extAbs, err := absIfSet(extDir)
		if err != nil {
			return err
		}
		if extAbs == "" {
			extAbs = DefaultExternalPluginsDir()
		}
		tplAbs, err := absIfSet(tplDir)
		if err != nil {
			return err
		}
		visionBin, toolsBin, pluginBinaries, err := bf.resolve()
		if err != nil {
			return err
		}
		_, err = StagePreinstalled(StageOptions{
			Profile:            profile,
			ModelsDir:          modelsAbs,
			TaxonDir:           taxonAbs,
			OutPluginsDir:      outAbs,
			AllowMissing:       allowMissing,
			ExternalPluginsDir: extAbs,
			TemplatesDir:       tplAbs,
			VisionPluginBinary: visionBin,
			ToolsPluginBinary:  toolsBin,
			PluginBinaries:     pluginBinaries,
		})
		return err

	case "bundle":
		fs := flag.NewFlagSet("bundle", flag.ContinueOnError)
		var outFlag, id, name, ver, summary string
		var pps multiFlag
		fs.StringVar(&outFlag, "out", "", "output .ppb bundle path (also accepted as positional arg)")
		fs.StringVar(&id, "bundle-id", "", "bundle id, e.g. bundle.birding")
		fs.StringVar(&name, "bundle-name", "", "bundle display name")
		fs.StringVar(&ver, "bundle-version", "", "bundle version")
		fs.StringVar(&summary, "bundle-summary", "", "optional bundle summary")
		fs.Var(&pps, "plugin-pp", "member .pp plugin archive path (repeatable)")
		pos, err := parseFlagsAndPositionals(fs, rest)
		if err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		if outFlag == "" && len(pos) > 0 {
			outFlag = pos[0]
		}
		if outFlag == "" {
			return fmt.Errorf("bundle requires output .ppb path (positional arg or --out)")
		}
		outAbs, err := filepath.Abs(outFlag)
		if err != nil {
			return err
		}
		absPPs := make([]string, 0, len(pps))
		for _, pp := range pps {
			abs, err := filepath.Abs(pp)
			if err != nil {
				return err
			}
			absPPs = append(absPPs, abs)
		}
		_, err = PackBundle(PackBundleOptions{
			OutPath:       outAbs,
			BundleID:      id,
			BundleName:    name,
			BundleVersion: ver,
			BundleSummary: summary,
			PluginPPs:     absPPs,
		})
		return err

	case "extension":
		fs := flag.NewFlagSet("extension", flag.ContinueOnError)
		var entry, appDir, hostID, api, id, version, keyPath, certPath, outPath, rootPath, legacyID, nshBin string
		var build int
		fs.StringVar(&entry, "entry", "", "extension entry TSX file (required)")
		fs.StringVar(&appDir, "app", "", "host app directory (required)")
		fs.StringVar(&hostID, "host", "", "host app id (required)")
		fs.StringVar(&api, "api", "", "host API version MAJOR.MINOR (required)")
		fs.StringVar(&id, "id", "", "extension package id (required)")
		fs.StringVar(&version, "version", "", "extension semantic version (required)")
		fs.IntVar(&build, "build", 0, "extension build number, positive integer (required)")
		fs.StringVar(&keyPath, "key", "", "release secret key path (required)")
		fs.StringVar(&certPath, "cert", "", "release certificate path (required)")
		fs.StringVar(&outPath, "out", "", "output .nshpkg path (required)")
		fs.StringVar(&rootPath, "root", "", "trusted root public key (.pub) to verify output")
		fs.StringVar(&legacyID, "legacy-id", "", "optional legacy Pitta plugin id (e.g. pitta.*)")
		fs.StringVar(&nshBin, "nsh-bin", "nsh", "path to nsh CLI binary")
		if _, err := parseFlagsAndPositionals(fs, rest); err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		entryAbs, err := absIfSet(entry)
		if err != nil {
			return err
		}
		appAbs, err := absIfSet(appDir)
		if err != nil {
			return err
		}
		keyAbs, err := absIfSet(keyPath)
		if err != nil {
			return err
		}
		certAbs, err := absIfSet(certPath)
		if err != nil {
			return err
		}
		outAbs, err := absIfSet(outPath)
		if err != nil {
			return err
		}
		rootAbs, err := absIfSet(rootPath)
		if err != nil {
			return err
		}
		_, err = PackExtension(ExtensionOptions{
			Entry:    entryAbs,
			AppDir:   appAbs,
			HostID:   hostID,
			API:      api,
			ID:       id,
			Version:  version,
			Build:    build,
			KeyPath:  keyAbs,
			CertPath: certAbs,
			OutPath:  outAbs,
			RootPath: rootAbs,
			LegacyID: legacyID,
			NshBin:   nshBin,
		}, nil)
		return err

	case "verify":
		fs := flag.NewFlagSet("verify", flag.ContinueOnError)
		var rootPath, nshBin string
		fs.StringVar(&rootPath, "root", "", "trusted root public key (.pub) for verifying .nshpkg")
		fs.StringVar(&nshBin, "nsh-bin", "nsh", "path to nsh CLI binary")
		pos, err := parseFlagsAndPositionals(fs, rest)
		if err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		if len(pos) == 0 {
			return fmt.Errorf("verify requires <file.pp|file.ppb|file.nshpkg|plugin-dir>")
		}
		rootAbs, err := absIfSet(rootPath)
		if err != nil {
			return err
		}
		for _, target := range pos {
			abs, err := filepath.Abs(target)
			if err != nil {
				return err
			}
			if err := VerifyTargetWithOptions(abs, VerifyOptions{
				RootPath: rootAbs,
				NshBin:   nshBin,
			}); err != nil {
				return err
			}
		}
		return nil

	case "init":
		fs := flag.NewFlagSet("init", flag.ContinueOnError)
		var dirFlag, id, name, ver, cat string
		var force bool
		fs.StringVar(&dirFlag, "dir", "", "target plugin directory (also accepted as positional arg)")
		fs.StringVar(&id, "id", "", "plugin id (defaults to org.pitta.<dirname>)")
		fs.StringVar(&name, "name", "", "plugin display name")
		fs.StringVar(&ver, "version", "0.1.0", "plugin version")
		fs.StringVar(&cat, "category", "view", "plugin category")
		fs.BoolVar(&force, "force", false, "overwrite existing plugin.toml")
		pos, err := parseFlagsAndPositionals(fs, rest)
		if err != nil {
			if errors.Is(err, flag.ErrHelp) {
				return nil
			}
			return err
		}
		if dirFlag == "" && len(pos) > 0 {
			dirFlag = pos[0]
		}
		if dirFlag == "" {
			return fmt.Errorf("init requires <dir> (positional arg or --dir)")
		}
		dirAbs, err := filepath.Abs(dirFlag)
		if err != nil {
			return err
		}
		return InitPlugin(InitOptions{
			Dir:      dirAbs,
			PluginID: id,
			Name:     name,
			Version:  ver,
			Category: cat,
			Force:    force,
		})

	default:
		printUsage()
		return fmt.Errorf("unknown subcommand %q", sub)
	}
}

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintf(os.Stderr, "Error: %v\n", err)
		os.Exit(2)
	}
}
