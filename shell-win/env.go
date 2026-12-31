package main

import (
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
)

const (
	envShellDir          = "XADE_SHELL_DIR"
	envShellPort         = "XADE_SHELL_PORT"
	envShellToken        = "XADE_SHELL_TOKEN"
	envShellSession      = "XADE_SHELL_SESSION"
	envShellOrigShell    = "XADE_SHELL_ORIG_SHELL"
	envShellOverride     = "XADE_SHELL_OVERRIDE"
	envShellOrigOverride = "XADE_SHELL_ORIG_OVERRIDE"
	shellUnsetValue      = "__xade_unset__"
)

type telemetryConfig struct {
	Port    int
	Token   string
	Session string
}

type shellEnv struct {
	Cleaned             []string
	ShellDir            string
	OrigShell           string
	HasOrigShell        bool
	OrigOverride        string
	HasOrigOverride     bool
	OverrideName        string
	Telemetry           *telemetryConfig
	HostShell           string
	HasBashEnv          bool
	HasExportedFunction bool
}

// pathContext converts MSYS/POSIX paths and PATH lists for a target OS. The
// target OS is explicit so the Windows rules can be exercised on any host.
type pathContext struct {
	goos    string
	tempDir string
	gitRoot string
}

func envIndexFor(goos string, entries []string, name string) int {
	for i, entry := range entries {
		eq := strings.IndexByte(entry, '=')
		if eq <= 0 {
			continue
		}
		key := entry[:eq]
		if key == name || (goos == "windows" && strings.EqualFold(key, name)) {
			return i
		}
	}
	return -1
}

func envIndex(entries []string, name string) int {
	return envIndexFor(runtime.GOOS, entries, name)
}

func envLookupFor(goos string, entries []string, name string) (string, bool) {
	i := envIndexFor(goos, entries, name)
	if i < 0 {
		return "", false
	}
	return entries[i][strings.IndexByte(entries[i], '=')+1:], true
}

func envLookup(entries []string, name string) (string, bool) {
	return envLookupFor(runtime.GOOS, entries, name)
}

func envSetFor(goos string, entries []string, name, value string) []string {
	i := envIndexFor(goos, entries, name)
	if i >= 0 {
		key := entries[i][:strings.IndexByte(entries[i], '=')]
		entries[i] = key + "=" + value
		return entries
	}
	return append(entries, name+"="+value)
}

func envSet(entries []string, name, value string) []string {
	return envSetFor(runtime.GOOS, entries, name, value)
}

func envUnsetFor(goos string, entries []string, name string) []string {
	i := envIndexFor(goos, entries, name)
	if i < 0 {
		return entries
	}
	return append(entries[:i], entries[i+1:]...)
}

func envUnset(entries []string, name string) []string {
	return envUnsetFor(runtime.GOOS, entries, name)
}

// mapDrivePath converts an MSYS style absolute drive path (/c/Users/x or
// /cygdrive/c/Users/x) to a Windows drive path with forward slashes.
func mapDrivePath(path string) string {
	if len(path) >= 2 && path[0] == '/' && isASCIILetter(path[1]) &&
		(len(path) == 2 || path[2] == '/') {
		drive := strings.ToUpper(path[1:2])
		rest := path[2:]
		if rest == "" {
			return drive + ":/"
		}
		return drive + ":" + rest
	}
	const cygdrive = "/cygdrive/"
	if strings.HasPrefix(path, cygdrive) && len(path) > len(cygdrive) {
		i := len(cygdrive)
		if isASCIILetter(path[i]) && (i+1 == len(path) || path[i+1] == '/') {
			drive := strings.ToUpper(path[i : i+1])
			rest := path[i+1:]
			if rest == "" {
				return drive + ":/"
			}
			return drive + ":" + rest
		}
	}
	return path
}

func normalizeMappedBase(path string) string {
	path = strings.ReplaceAll(path, "\\", "/")
	path = strings.TrimRight(path, "/")
	return path
}

// mapWindowsPath maps the POSIX paths Git Bash exposes on Windows. Paths it
// cannot map are left as-is so the caller can send the command to host bash.
func mapWindowsPath(path, tempDir, gitRoot string) string {
	if path == "" {
		return path
	}
	// //x with no further slash protects a Windows switch such as cmd //c:
	// turn it into /x. A longer //... path is a UNC path and stays as-is.
	if strings.HasPrefix(path, "//") {
		if !strings.ContainsAny(path[2:], "/\\") {
			return path[1:]
		}
		return path
	}
	if mapped := mapDrivePath(path); mapped != path {
		return mapped
	}
	if path == "/dev/null" {
		return "NUL"
	}
	if path == "/tmp" || strings.HasPrefix(path, "/tmp/") {
		if tempDir != "" {
			temp := normalizeMappedBase(tempDir)
			return temp + strings.TrimPrefix(path, "/tmp")
		}
		return path
	}
	if gitRoot != "" {
		root := normalizeMappedBase(gitRoot)
		for _, prefix := range []string{"/usr", "/mingw64", "/mingw32", "/ucrt64", "/clang64"} {
			if path == prefix || strings.HasPrefix(path, prefix+"/") {
				return root + path
			}
		}
		if path == "/bin" || strings.HasPrefix(path, "/bin/") {
			return root + "/usr" + path
		}
		if path == "/sbin" || strings.HasPrefix(path, "/sbin/") {
			return root + "/usr" + path
		}
	}
	return path
}

func mapPathForOS(goos, path, tempDir, gitRoot string) string {
	if goos == "windows" {
		return mapWindowsPath(path, tempDir, gitRoot)
	}
	// Preserve the existing drive mapping in the non-Windows wrapper path.
	return mapDrivePath(path)
}

// mapMSYSPath converts a POSIX drive path for the current host. The Windows
// wrapper in production passes its explicit context via pathContext.
func mapMSYSPath(path string) string {
	root := ""
	if runtime.GOOS == "windows" {
		root = gitBashRoot(os.Getenv("XADE_SHELL_HOST_SHELL"))
	}
	temp := ""
	if runtime.GOOS == "windows" {
		temp, _ = envLookup(os.Environ(), "TEMP")
		if temp == "" {
			temp, _ = envLookup(os.Environ(), "TMP")
		}
		if temp == "" {
			temp = os.TempDir()
		}
	}
	return mapPathForOS(runtime.GOOS, path, temp, root)
}

func isASCIILetter(b byte) bool {
	return (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z')
}

func (c pathContext) mapPath(path string) string {
	return mapPathForOS(c.goos, path, c.tempDir, c.gitRoot)
}

func (c pathContext) mapPathListValue(value string) string {
	if !strings.HasPrefix(value, "/") {
		return value
	}
	var segments []string
	start := 0
	for i := 0; i <= len(value); i++ {
		isSep := i < len(value) && (value[i] == ':' || value[i] == ';')
		if i < len(value) && !isSep {
			continue
		}
		if isSep && value[i] == ':' && i == start+1 && isASCIILetter(value[start]) {
			continue
		}
		segment := value[start:i]
		if strings.HasPrefix(segment, "/") {
			segment = c.mapPath(segment)
		}
		segments = append(segments, segment)
		start = i + 1
	}
	return strings.Join(segments, ";")
}

func (c pathContext) mapArg(arg string) string {
	if c.goos != "windows" {
		return mapDrivePath(arg)
	}
	if arg == "/dev/null" {
		return "NUL"
	}
	if arg == "" {
		return arg
	}
	if eq := strings.IndexByte(arg, '='); eq > 0 {
		lhs := arg[:eq]
		if strings.HasPrefix(arg, "--") || validShellName(lhs) {
			return lhs + "=" + c.mapPathListValue(arg[eq+1:])
		}
	}
	if strings.HasPrefix(arg, "/") {
		return c.mapPathListValue(arg)
	}
	return arg
}

func (c pathContext) mapPathArgs(args []string, noPathConv bool) []string {
	mapped := make([]string, len(args))
	for i, arg := range args {
		if c.goos == "windows" && noPathConv {
			mapped[i] = arg
		} else {
			mapped[i] = c.mapArg(arg)
		}
	}
	return mapped
}

func mapPathArgsForOS(goos string, args []string, tempDir, gitRoot string, noPathConv bool) []string {
	return pathContext{goos: goos, tempDir: tempDir, gitRoot: gitRoot}.mapPathArgs(args, noPathConv)
}

func mapPathArgs(args []string) []string {
	noPathConv := false
	if value, ok := envLookup(os.Environ(), "MSYS_NO_PATHCONV"); ok && value != "" && value != "0" {
		noPathConv = true
	}
	return pathContext{goos: runtime.GOOS}.mapPathArgs(args, noPathConv)
}

// mapPathArgsWithEnv maps command arguments against the current interpreter
// environment, honoring MSYS_NO_PATHCONV.
func (c pathContext) mapPathArgsWithEnv(args []string, lookup func(string) (string, bool)) []string {
	noPathConv := false
	if value, ok := lookup("MSYS_NO_PATHCONV"); ok && value != "" && value != "0" {
		noPathConv = true
	}
	return c.mapPathArgs(args, noPathConv)
}

// windowsDrivePath renders a directory the way Windows pwd -W does: forward
// slashes and an explicit drive letter. On other platforms a non-Windows path
// is returned as-is.
func windowsDrivePath(dir string) string {
	dir = mapMSYSPath(dir)
	if len(dir) >= 2 && isASCIILetter(dir[0]) && dir[1] == ':' {
		return strings.ReplaceAll(dir, "\\", "/")
	}
	return dir
}

func normalizePath(path string) string {
	path = mapMSYSPath(path)
	if path == "" {
		return ""
	}
	clean := filepath.Clean(path)
	if abs, err := filepath.Abs(clean); err == nil {
		clean = abs
	}
	if resolved, err := filepath.EvalSymlinks(clean); err == nil {
		clean = resolved
	}
	if runtime.GOOS == "windows" {
		clean = strings.ToLower(clean)
	}
	return clean
}

func samePath(a, b string) bool {
	if a == "" || b == "" {
		return false
	}
	return normalizePath(a) == normalizePath(b)
}

func pathPointsInside(path, dir string) bool {
	if path == "" || dir == "" {
		return false
	}
	p := normalizePath(path)
	d := normalizePath(dir)
	if p == d {
		return true
	}
	sep := string(filepath.Separator)
	return strings.HasPrefix(p, strings.TrimSuffix(d, sep)+sep)
}

func splitWindowsColonChunk(chunk string) []string {
	var out []string
	start := 0
	for i := 0; i < len(chunk); i++ {
		if chunk[i] != ':' {
			continue
		}
		// Keep a drive-letter colon (C:/...) inside the current entry.
		if i == start+1 && isASCIILetter(chunk[start]) {
			continue
		}
		out = append(out, chunk[start:i])
		start = i + 1
	}
	out = append(out, chunk[start:])
	return out
}

func splitPathListForOS(goos, value string) []string {
	if goos == "windows" {
		// PATH may mix semicolon separators with colon-separated MSYS
		// segments after a snapshot or export; split on semicolons first,
		// then split each remaining chunk on non-drive colons.
		var out []string
		for _, chunk := range strings.Split(value, ";") {
			out = append(out, splitWindowsColonChunk(chunk)...)
		}
		return out
	}
	return filepath.SplitList(value)
}

func splitPathList(value string) []string {
	return splitPathListForOS(runtime.GOOS, value)
}

// convertPathListForOS converts POSIX PATH entries for the target OS. On
// Windows every entry is mapped to a Windows path and joined with semicolons.
func convertPathListForOS(c pathContext, value string) string {
	if c.goos != "windows" {
		return value
	}
	var parts []string
	for _, entry := range splitPathListForOS(c.goos, value) {
		if entry == "" {
			continue
		}
		parts = append(parts, c.mapPath(entry))
	}
	return strings.Join(parts, ";")
}

func gitBashRoot(hostShell string) string {
	if hostShell == "" {
		return ""
	}
	p := normalizeMappedBase(hostShell)
	idx := strings.LastIndex(p, "/")
	if idx < 0 {
		base := strings.ToLower(p)
		if base == "bash.exe" || base == "bash" {
			return ""
		}
		return ""
	}
	base := strings.ToLower(p[idx+1:])
	if base != "bash.exe" && base != "bash" {
		return ""
	}
	dir := p[:idx]
	lower := strings.ToLower(dir)
	for _, suffix := range []string{"/usr/bin", "/mingw64/bin", "/mingw32/bin", "/bin", "/cmd"} {
		if strings.HasSuffix(lower, suffix) && len(dir) > len(suffix) {
			return dir[:len(dir)-len(suffix)]
		}
	}
	return ""
}

func isExecutableFileForOS(goos, path string) bool {
	info, err := os.Stat(path)
	if err != nil || info.IsDir() {
		return false
	}
	if goos == "windows" {
		return true
	}
	return info.Mode()&0o111 != 0
}

func isExecutableFile(path string) bool {
	return isExecutableFileForOS(runtime.GOOS, path)
}

func busyboxDir(shellDir, exePath string) string {
	if shellDir != "" {
		candidate := filepath.Join(shellDir, "busybox")
		if info, err := os.Stat(candidate); err == nil && info.IsDir() {
			return candidate
		}
	}
	if exePath != "" {
		candidate := filepath.Join(filepath.Dir(exePath), "busybox")
		if info, err := os.Stat(candidate); err == nil && info.IsDir() {
			return candidate
		}
	}
	return ""
}

func restoreIfInsideForOS(goos string, entries []string, name, shellDir, original string, hasOriginal bool) []string {
	current, ok := envLookupFor(goos, entries, name)
	if !ok || !pathPointsInside(current, shellDir) {
		return entries
	}
	if hasOriginal && original != shellUnsetValue {
		return envSetFor(goos, entries, name, original)
	}
	return envUnsetFor(goos, entries, name)
}

func restoreIfInside(entries []string, name, shellDir, original string, hasOriginal bool) []string {
	return restoreIfInsideForOS(runtime.GOOS, entries, name, shellDir, original, hasOriginal)
}

// cleanEnvironmentForOS reads and removes all XADE_SHELL_* variables, strips
// only XADE_SHELL_DIR from PATH, restores overridden shell variables that still
// point inside it, maps MSYS paths, and puts a bundled busybox folder first on
// PATH.
func cleanEnvironmentForOS(goos string, environ []string, exePath string) *shellEnv {
	entries := append([]string(nil), environ...)
	info := &shellEnv{}

	token, _ := envLookupFor(goos, entries, envShellToken)
	portText, _ := envLookupFor(goos, entries, envShellPort)
	session, _ := envLookupFor(goos, entries, envShellSession)
	if dir, ok := envLookupFor(goos, entries, envShellDir); ok {
		info.ShellDir = strings.TrimSpace(dir)
	}
	if value, ok := envLookupFor(goos, entries, envShellOrigShell); ok {
		info.OrigShell, info.HasOrigShell = value, true
	}
	if value, ok := envLookupFor(goos, entries, envShellOverride); ok {
		info.OverrideName = strings.TrimSpace(value)
	}
	if value, ok := envLookupFor(goos, entries, envShellOrigOverride); ok {
		info.OrigOverride, info.HasOrigOverride = value, true
	}

	for i := len(entries) - 1; i >= 0; i-- {
		eq := strings.IndexByte(entries[i], '=')
		if eq <= 0 {
			continue
		}
		key := entries[i][:eq]
		if strings.HasPrefix(strings.ToUpper(key), "BASH_FUNC_") {
			info.HasExportedFunction = true
		}
		if strings.HasPrefix(strings.ToUpper(key), "XADE_SHELL_") {
			entries = append(entries[:i], entries[i+1:]...)
		}
	}
	if _, ok := envLookupFor(goos, entries, "BASH_ENV"); ok {
		info.HasBashEnv = true
	}

	tempDir := ""
	if goos == "windows" {
		tempDir, _ = envLookupFor(goos, entries, "TEMP")
		if tempDir == "" {
			tempDir, _ = envLookupFor(goos, entries, "TMP")
		}
		if tempDir == "" {
			tempDir = os.TempDir()
		}
	}
	ctx := pathContext{goos: goos, tempDir: tempDir}

	if pathValue, ok := envLookupFor(goos, entries, "PATH"); ok {
		var parts []string
		busy := ctx.mapPath(busyboxDir(info.ShellDir, exePath))
		for _, entry := range splitPathListForOS(goos, pathValue) {
			if entry == "" {
				continue
			}
			if info.ShellDir != "" && samePath(entry, info.ShellDir) {
				continue
			}
			if busy != "" && samePath(entry, busy) {
				continue
			}
			parts = append(parts, ctx.mapPath(entry))
		}
		if busy != "" {
			parts = append([]string{busy}, parts...)
		}
		sep := string(os.PathListSeparator)
		if goos == "windows" {
			sep = ";"
		} else if strings.Contains(pathValue, ";") {
			sep = ";"
		}
		entries = envSetFor(goos, entries, "PATH", strings.Join(parts, sep))
	} else if busybox := busyboxDir(info.ShellDir, exePath); busybox != "" {
		entries = envSetFor(goos, entries, "PATH", ctx.mapPath(busybox))
	}

	if info.ShellDir != "" {
		shellOriginal, hasShellOriginal := "", false
		if info.HasOrigShell {
			shellOriginal, hasShellOriginal = info.OrigShell, true
		} else if info.OverrideName == "SHELL" {
			shellOriginal, hasShellOriginal = info.OrigOverride, info.HasOrigOverride
		}
		entries = restoreIfInsideForOS(goos, entries, "SHELL", info.ShellDir, shellOriginal, hasShellOriginal)
		if info.OverrideName != "" && info.OverrideName != "SHELL" {
			entries = restoreIfInsideForOS(goos, entries, info.OverrideName, info.ShellDir, info.OrigOverride, info.HasOrigOverride)
		}
	}

	if token != "" {
		if port, err := strconv.Atoi(strings.TrimSpace(portText)); err == nil && port > 0 && port <= 65535 {
			info.Telemetry = &telemetryConfig{Port: port, Token: token, Session: session}
		}
	}

	info.Cleaned = entries
	info.HostShell = resolveHostShellForOS(goos, info, exePath)
	if goos == "windows" {
		if root := gitBashRoot(info.HostShell); root != "" {
			ctx.gitRoot = root
			if pathValue, ok := envLookupFor(goos, entries, "PATH"); ok {
				var parts []string
				for _, entry := range splitPathListForOS(goos, pathValue) {
					if entry == "" {
						continue
					}
					parts = append(parts, ctx.mapPath(entry))
				}
				info.Cleaned = envSetFor(goos, info.Cleaned, "PATH", strings.Join(parts, ";"))
			}
		}
	}
	return info
}

func cleanEnvironment(environ []string, exePath string) *shellEnv {
	return cleanEnvironmentForOS(runtime.GOOS, environ, exePath)
}

func (e *shellEnv) pathContext(goos string) pathContext {
	tempDir := ""
	if goos == "windows" {
		tempDir, _ = envLookupFor(goos, e.Cleaned, "TEMP")
		if tempDir == "" {
			tempDir, _ = envLookupFor(goos, e.Cleaned, "TMP")
		}
		if tempDir == "" {
			tempDir = os.TempDir()
		}
	}
	return pathContext{goos: goos, tempDir: tempDir, gitRoot: gitBashRoot(e.HostShell)}
}

func isBashExeName(path string) bool {
	return strings.EqualFold(filepath.Base(path), "bash.exe")
}

func acceptableHostShellForOS(goos, path string, info *shellEnv, exePath string) bool {
	if path == "" || path == shellUnsetValue {
		return false
	}
	if !isBashExeName(path) || !isExecutableFileForOS(goos, path) {
		return false
	}
	if info.ShellDir != "" && pathPointsInside(path, info.ShellDir) {
		return false
	}
	if exePath != "" && samePath(path, exePath) {
		return false
	}
	return true
}

func acceptableHostShell(path string, info *shellEnv, exePath string) bool {
	return acceptableHostShellForOS(runtime.GOOS, path, info, exePath)
}

// resolveHostShellForOS finds the real Git Bash bash.exe from the saved
// originals, standard Git installation paths, and PATH, excluding
// XADE_SHELL_DIR and the wrapper itself.
func resolveHostShellForOS(goos string, info *shellEnv, exePath string) string {
	if info.HasOrigOverride && info.OrigOverride != shellUnsetValue &&
		acceptableHostShellForOS(goos, info.OrigOverride, info, exePath) {
		return info.OrigOverride
	}
	if info.HasOrigShell && info.OrigShell != shellUnsetValue &&
		acceptableHostShellForOS(goos, info.OrigShell, info, exePath) {
		return info.OrigShell
	}

	var standards []string
	programFiles := []string{"C:\\Program Files", "C:\\Program Files (x86)"}
	for _, key := range []string{"ProgramFiles", "ProgramFiles(x86)"} {
		if value, ok := envLookupFor(goos, info.Cleaned, key); ok && value != "" {
			programFiles = append(programFiles, mapMSYSPath(value))
		}
	}
	if local, ok := envLookupFor(goos, info.Cleaned, "LOCALAPPDATA"); ok && local != "" {
		standards = append(standards, filepath.Join(mapMSYSPath(local), "Programs", "Git", "bin", "bash.exe"))
	}
	for _, root := range programFiles {
		standards = append(standards,
			filepath.Join(root, "Git", "bin", "bash.exe"),
			filepath.Join(root, "Git", "usr", "bin", "bash.exe"),
			filepath.Join(root, "Git", "cmd", "bash.exe"),
		)
	}
	for _, candidate := range standards {
		if acceptableHostShellForOS(goos, candidate, info, exePath) {
			return candidate
		}
	}

	if pathValue, ok := envLookupFor(goos, info.Cleaned, "PATH"); ok {
		for _, entry := range splitPathListForOS(goos, pathValue) {
			if entry == "" {
				continue
			}
			if info.ShellDir != "" && pathPointsInside(entry, info.ShellDir) {
				continue
			}
			candidate := filepath.Join(mapMSYSPath(entry), "bash.exe")
			if acceptableHostShellForOS(goos, candidate, info, exePath) {
				return candidate
			}
		}
	}
	return ""
}

func resolveHostShell(info *shellEnv, exePath string) string {
	return resolveHostShellForOS(runtime.GOOS, info, exePath)
}
