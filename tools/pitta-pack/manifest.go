package main

import (
	"fmt"
	"math"
	"os"
	"regexp"
	"sort"
	"strconv"
	"strings"

	"github.com/BurntSushi/toml"
)

var (
	pluginIDRe    = regexp.MustCompile(`^[a-z0-9][a-z0-9._-]*$`)
	nshAPIRe      = regexp.MustCompile(`^[0-9]+\.[0-9]+$`)
	bareTOMLKeyRe = regexp.MustCompile(`^[A-Za-z0-9_-]+$`)
)

var validWorkerModes = map[string]bool{
	"none":    true,
	"process": true,
	"host":    true,
}

var topLevelKeyOrder = []string{
	"schema",
	"id",
	"legacy_id",
	"extension_id",
	"name",
	"version",
	"build",
	"category",
	"vendor",
	"summary",
	"pitta_version",
	"min_pitta_version",
	"nsh_api",
	"extension_package",
	"worker_mode",
	"wit_world",
	"onnx_opset",
	"license",
	"commercial_ok",
	"estimated_ram_mb",
	"targets",
	"permissions",
}

func toInt64(v any) (int64, bool) {
	switch n := v.(type) {
	case int:
		return int64(n), true
	case int8:
		return int64(n), true
	case int16:
		return int64(n), true
	case int32:
		return int64(n), true
	case int64:
		return n, true
	case uint:
		return int64(n), true
	case uint8:
		return int64(n), true
	case uint16:
		return int64(n), true
	case uint32:
		return int64(n), true
	case uint64:
		if n <= math.MaxInt64 {
			return int64(n), true
		}
		return 0, false
	default:
		return 0, false
	}
}

func toMapSlice(v any) ([]map[string]any, bool) {
	switch arr := v.(type) {
	case []map[string]any:
		if len(arr) == 0 {
			return nil, false
		}
		return arr, true
	case []any:
		if len(arr) == 0 {
			return nil, false
		}
		out := make([]map[string]any, 0, len(arr))
		for _, item := range arr {
			m, ok := item.(map[string]any)
			if !ok {
				return nil, false
			}
			out = append(out, m)
		}
		return out, true
	default:
		return nil, false
	}
}

func deepCopyValue(v any) any {
	switch typed := v.(type) {
	case map[string]any:
		return DeepCopyMap(typed)
	case []map[string]any:
		out := make([]map[string]any, len(typed))
		for i, item := range typed {
			out[i] = DeepCopyMap(item)
		}
		return out
	case []any:
		out := make([]any, len(typed))
		for i, item := range typed {
			out[i] = deepCopyValue(item)
		}
		return out
	case []string:
		out := make([]string, len(typed))
		copy(out, typed)
		return out
	default:
		return typed
	}
}

// DeepCopyMap returns a deep copy of a decoded TOML manifest table.
func DeepCopyMap(m map[string]any) map[string]any {
	if m == nil {
		return nil
	}
	out := make(map[string]any, len(m))
	for k, v := range m {
		out[k] = deepCopyValue(v)
	}
	return out
}

// ValidatePluginID enforces Pitta's plugin ID format `[a-z0-9][a-z0-9._-]*` without `..`.
func ValidatePluginID(raw any) (string, error) {
	id, ok := raw.(string)
	if !ok || id == "" {
		return "", fmt.Errorf("plugin.toml missing non-empty string 'id'")
	}
	if strings.Contains(id, "..") || !pluginIDRe.MatchString(id) {
		return "", fmt.Errorf("invalid plugin id %q: must match [a-z0-9._-] without '..'", id)
	}
	return id, nil
}

// ValidateNSHAPI enforces nsh host API version format `MAJOR.MINOR`.
func ValidateNSHAPI(api string) error {
	if !nshAPIRe.MatchString(api) {
		return fmt.Errorf("invalid nsh API version %q: expected MAJOR.MINOR (e.g. 1.0)", api)
	}
	return nil
}

// ValidateManifest validates plugin.toml Schema v1 and v2 fields required by Pitta's runtime & installer.
func ValidateManifest(manifest map[string]any) error {
	schemaVal, ok := toInt64(manifest["schema"])
	if !ok || (schemaVal != 1 && schemaVal != 2) {
		return fmt.Errorf("unsupported plugin.toml schema: %v (expected 1 or 2)", manifest["schema"])
	}
	if _, err := ValidatePluginID(manifest["id"]); err != nil {
		return err
	}
	for _, key := range []string{"name", "version", "category", "license"} {
		s, ok := manifest[key].(string)
		if !ok || strings.TrimSpace(s) == "" {
			return fmt.Errorf("plugin.toml missing required string field %q", key)
		}
	}
	if _, ok := manifest["commercial_ok"].(bool); !ok {
		return fmt.Errorf("plugin.toml missing required boolean field 'commercial_ok'")
	}

	if schemaVal == 1 {
		pv, _ := manifest["pitta_version"].(string)
		mpv, _ := manifest["min_pitta_version"].(string)
		if strings.TrimSpace(pv) == "" && strings.TrimSpace(mpv) == "" {
			return fmt.Errorf("plugin.toml missing 'pitta_version' (or legacy 'min_pitta_version')")
		}
		exts, ok := toMapSlice(manifest["extensions"])
		if !ok || len(exts) == 0 {
			return fmt.Errorf("plugin.toml must declare at least one [[extensions]] entry")
		}
		for idx, ext := range exts {
			pt, ok := ext["point"].(string)
			if !ok || pt == "" {
				return fmt.Errorf("extensions[%d] missing non-empty 'point'", idx)
			}
		}
		return nil
	}

	// Schema v2: host extension metadata (all extra fields are optional).
	if rawBuild, exists := manifest["build"]; exists {
		n, ok := toInt64(rawBuild)
		if !ok || n <= 0 {
			return fmt.Errorf("plugin.toml 'build' must be a positive integer, got %v", rawBuild)
		}
	}
	hasExtID := false
	if rawExtID, exists := manifest["extension_id"]; exists {
		s, ok := rawExtID.(string)
		if !ok || strings.TrimSpace(s) == "" {
			return fmt.Errorf("plugin.toml 'extension_id' must be a non-empty string")
		}
		if _, err := ValidatePluginID(s); err != nil {
			return fmt.Errorf("invalid 'extension_id': %w", err)
		}
		hasExtID = true
	}
	if rawLegacyID, exists := manifest["legacy_id"]; exists {
		s, ok := rawLegacyID.(string)
		if !ok || strings.TrimSpace(s) == "" {
			return fmt.Errorf("plugin.toml 'legacy_id' must be a non-empty string")
		}
		if _, err := ValidatePluginID(s); err != nil {
			return fmt.Errorf("invalid 'legacy_id': %w", err)
		}
	}
	if rawAPI, exists := manifest["nsh_api"]; exists {
		s, ok := rawAPI.(string)
		if !ok {
			return fmt.Errorf("plugin.toml 'nsh_api' must be a string in MAJOR.MINOR format")
		}
		if err := ValidateNSHAPI(s); err != nil {
			return fmt.Errorf("plugin.toml %w", err)
		}
	}
	if rawPkg, exists := manifest["extension_package"]; exists {
		s, ok := rawPkg.(string)
		if !ok || strings.TrimSpace(s) == "" {
			return fmt.Errorf("plugin.toml 'extension_package' must be a non-empty string")
		}
	}
	if rawMode, exists := manifest["worker_mode"]; exists {
		s, ok := rawMode.(string)
		if !ok || !validWorkerModes[s] {
			return fmt.Errorf("plugin.toml 'worker_mode' must be one of \"none\", \"process\", \"host\", got %v", rawMode)
		}
	}

	rawExts, hasExts := manifest["extensions"]
	if hasExts {
		exts, ok := toMapSlice(rawExts)
		if !ok {
			return fmt.Errorf("plugin.toml 'extensions' must be a non-empty array of tables")
		}
		for idx, ext := range exts {
			pt, ok := ext["point"].(string)
			if !ok || pt == "" {
				return fmt.Errorf("extensions[%d] missing non-empty 'point'", idx)
			}
		}
	} else if !hasExtID {
		return fmt.Errorf("plugin.toml schema 2 must declare at least one [[extensions]] entry or 'extension_id'")
	}
	return nil
}

// DecodeManifestBytes decodes TOML bytes into a generic map without validating plugin-specific rules.
func DecodeManifestBytes(data []byte) (map[string]any, error) {
	var raw map[string]any
	if _, err := toml.Decode(string(data), &raw); err != nil {
		return nil, err
	}
	if raw == nil {
		raw = make(map[string]any)
	}
	return raw, nil
}

// LoadManifestFile loads and validates a plugin.toml file, stripping any pre-existing [[files]] entries.
func LoadManifestFile(manifestPath string) (map[string]any, error) {
	data, err := os.ReadFile(manifestPath)
	if err != nil {
		return nil, fmt.Errorf("missing or unreadable plugin manifest %s: %w", manifestPath, err)
	}
	m, err := DecodeManifestBytes(data)
	if err != nil {
		return nil, fmt.Errorf("parse manifest %s: %w", manifestPath, err)
	}
	delete(m, "files")
	if err := ValidateManifest(m); err != nil {
		return nil, fmt.Errorf("%s: %w", manifestPath, err)
	}
	return m, nil
}

func formatTOMLKey(key string) string {
	if bareTOMLKeyRe.MatchString(key) {
		return key
	}
	return strconv.Quote(key)
}

func formatTOMLValue(val any) (string, error) {
	switch v := val.(type) {
	case bool:
		if v {
			return "true", nil
		}
		return "false", nil
	case int, int8, int16, int32, int64, uint, uint8, uint16, uint32, uint64:
		n, _ := toInt64(v)
		return strconv.FormatInt(n, 10), nil
	case float32:
		return formatTOMLFloat(float64(v))
	case float64:
		return formatTOMLFloat(v)
	case string:
		return strconv.Quote(v), nil
	case []string:
		parts := make([]string, len(v))
		for i, item := range v {
			parts[i] = strconv.Quote(item)
		}
		return "[" + strings.Join(parts, ", ") + "]", nil
	case []map[string]any:
		parts := make([]string, 0, len(v))
		for _, item := range v {
			s, err := formatInlineTable(item)
			if err != nil {
				return "", err
			}
			parts = append(parts, s)
		}
		return "[" + strings.Join(parts, ", ") + "]", nil
	case []any:
		parts := make([]string, 0, len(v))
		for _, item := range v {
			if m, ok := item.(map[string]any); ok {
				s, err := formatInlineTable(m)
				if err != nil {
					return "", err
				}
				parts = append(parts, s)
			} else {
				s, err := formatTOMLValue(item)
				if err != nil {
					return "", err
				}
				parts = append(parts, s)
			}
		}
		return "[" + strings.Join(parts, ", ") + "]", nil
	case map[string]any:
		return formatInlineTable(v)
	default:
		return "", fmt.Errorf("unsupported TOML value type %T", val)
	}
}

func formatTOMLFloat(f float64) (string, error) {
	if math.IsNaN(f) || math.IsInf(f, 0) {
		return "", fmt.Errorf("unsupported non-finite float %v", f)
	}
	s := strconv.FormatFloat(f, 'g', -1, 64)
	if !strings.ContainsAny(s, ".eE") {
		s += ".0"
	}
	return s, nil
}

func sortedTableKeys(m map[string]any, priorityOrder []string) []string {
	seen := make(map[string]bool, len(m))
	keys := make([]string, 0, len(m))
	for _, k := range priorityOrder {
		if _, ok := m[k]; ok && !seen[k] {
			keys = append(keys, k)
			seen[k] = true
		}
	}
	rest := make([]string, 0, len(m))
	for k := range m {
		if !seen[k] {
			rest = append(rest, k)
		}
	}
	sort.Strings(rest)
	return append(keys, rest...)
}

func formatInlineTable(m map[string]any) (string, error) {
	keys := sortedTableKeys(m, nil)
	pairs := make([]string, 0, len(keys))
	for _, k := range keys {
		val := m[k]
		if val == nil {
			continue
		}
		s, err := formatTOMLValue(val)
		if err != nil {
			return "", err
		}
		pairs = append(pairs, fmt.Sprintf("%s = %s", formatTOMLKey(k), s))
	}
	return "{ " + strings.Join(pairs, ", ") + " }", nil
}

func writeTableBody(lines *[]string, table map[string]any, prefix []string, keyOrder []string) error {
	keys := sortedTableKeys(table, keyOrder)
	var scalarKeys, subtableKeys, arrayTableKeys []string
	for _, k := range keys {
		v := table[k]
		if v == nil {
			continue
		}
		if _, isMap := v.(map[string]any); isMap {
			subtableKeys = append(subtableKeys, k)
		} else if _, isArrTbl := toMapSlice(v); isArrTbl {
			arrayTableKeys = append(arrayTableKeys, k)
		} else {
			scalarKeys = append(scalarKeys, k)
		}
	}

	for _, k := range scalarKeys {
		valStr, err := formatTOMLValue(table[k])
		if err != nil {
			return err
		}
		*lines = append(*lines, fmt.Sprintf("%s = %s", formatTOMLKey(k), valStr))
	}

	for _, k := range subtableKeys {
		if len(*lines) > 0 && (*lines)[len(*lines)-1] != "" {
			*lines = append(*lines, "")
		}
		subPrefix := append(append([]string(nil), prefix...), k)
		headerParts := make([]string, len(subPrefix))
		for i, p := range subPrefix {
			headerParts[i] = formatTOMLKey(p)
		}
		*lines = append(*lines, "["+strings.Join(headerParts, ".")+"]")
		subMap := table[k].(map[string]any)
		if err := writeTableBody(lines, subMap, subPrefix, nil); err != nil {
			return err
		}
	}

	for _, k := range arrayTableKeys {
		arrPrefix := append(append([]string(nil), prefix...), k)
		headerParts := make([]string, len(arrPrefix))
		for i, p := range arrPrefix {
			headerParts[i] = formatTOMLKey(p)
		}
		header := "[[" + strings.Join(headerParts, ".") + "]]"
		items, _ := toMapSlice(table[k])
		var itemOrder []string
		if k == "files" {
			itemOrder = []string{"path", "size_bytes", "sha256"}
		}
		for _, item := range items {
			if len(*lines) > 0 && (*lines)[len(*lines)-1] != "" {
				*lines = append(*lines, "")
			}
			*lines = append(*lines, header)
			if err := writeTableBody(lines, item, arrPrefix, itemOrder); err != nil {
				return err
			}
		}
	}
	return nil
}

// DumpTOML serializes a manifest/bundle map deterministically and verifies round-trip TOML decoding.
func DumpTOML(data map[string]any) (string, error) {
	order := make([]string, 0, len(data))
	seen := make(map[string]bool, len(data))
	for _, k := range topLevelKeyOrder {
		if _, ok := data[k]; ok {
			order = append(order, k)
			seen[k] = true
		}
	}
	var middle []string
	for k := range data {
		if !seen[k] && k != "files" {
			middle = append(middle, k)
		}
	}
	sort.Strings(middle)
	order = append(order, middle...)
	if _, hasFiles := data["files"]; hasFiles {
		order = append(order, "files")
	}

	var lines []string
	if err := writeTableBody(&lines, data, nil, order); err != nil {
		return "", err
	}
	text := strings.TrimRight(strings.Join(lines, "\n"), "\n") + "\n"

	parsed, err := DecodeManifestBytes([]byte(text))
	if err != nil {
		return "", fmt.Errorf("serialized TOML failed round-trip decode: %w", err)
	}
	if parsed["id"] != data["id"] || parsed["version"] != data["version"] {
		return "", fmt.Errorf("serialized plugin.toml failed round-trip id/version check")
	}
	return text, nil
}
