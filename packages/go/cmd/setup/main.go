// Xberg maintains the setup command until the pinned Alef includes the Linux
// cache verification in Alef #1308.
// cmd/setup downloads the platform-specific native FFI library from GitHub
// releases into a versioned per-user cache, verifies its SHA-256 checksum,
// and writes a machine-local cgo link shim into a consumer package so that
// `go build`/`go test` can find the native library without shipping it
// inside the published Go module (module zips only contain the git tag's
// files, and native libraries are far too large — and too platform-specific
// — to commit).
//
// Usage:
//
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup                  # write the shim into ./
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup -dir path/to/pkg  # write the shim into a specific package
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup -lib-dir .lib     # vendor mode: extract natives, skip the shim
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup -print-env        # print CGO_CFLAGS/CGO_LDFLAGS exports
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup -link static      # link the explicit static archive
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup -platform linux-x86_64-musl # select a release platform
//	go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup -force            # force re-download even if cached
//
// It lives in its own `package main` subdirectory, so it is never linked into
// the binding library and needs no build-constraint guard — keeping it
// guard-free lets consumers (and the test-app runner) execute it directly.
package main

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"debug/elf"
	"encoding/hex"
	"errors"
	"flag"
	"fmt"
	"go/parser"
	"go/token"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
)

const (
	moduleVersion     = "2.0.0-rc.1"
	repoURL           = "https://github.com/xberg-io/xberg"
	assetPrefix       = "xberg"
	ffiLibName        = "xberg_ffi"
	crateName         = "xberg"
	shimFilename      = "xberg_cgo_link.go"
	versionIdent      = "2_0_0_rc_1"
	envOverrideVar    = "XBERG_GO_NATIVE_BASE_URL"
	bindingImportPath = "github.com/xberg-io/xberg/packages/go/v2"
	bindingImportName = "xbergnativesetup"
)

// options holds the parsed CLI flags.
type options struct {
	dir              string
	libDir           string
	link             string
	platformOverride string
	printEnv         bool
	force            bool
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintf(os.Stderr, "Error: %v\n", err)
		os.Exit(1)
	}
}

func run() error {
	opts := parseFlags()

	platform, err := platformDir(opts.platformOverride)
	if err != nil {
		return fmt.Errorf("determine platform: %w", err)
	}
	if opts.link != "dynamic" && opts.link != "static" {
		return fmt.Errorf("invalid -link %q: expected dynamic or static", opts.link)
	}

	cacheDir, err := nativeCacheDir(platform, opts.link)
	if err != nil {
		return fmt.Errorf("determine native cache directory: %w", err)
	}

	available := false
	if !opts.force {
		available, err = nativeLibraryAvailable(cacheDir, opts.link)
		if err != nil {
			return fmt.Errorf("inspect native cache: %w", err)
		}
	}
	if !available {
		if err := downloadAndVerify(cacheDir, platform, opts.link); err != nil {
			return fmt.Errorf("download native library: %w", err)
		}
		if err := verifyPublishedNativeLibrary(cacheDir, opts.link); err != nil {
			return fmt.Errorf("verify native library: %w", err)
		}
	}

	switch {
	case opts.libDir != "":
		return vendorMode(cacheDir, opts.libDir, platform, opts.link)
	case opts.printEnv:
		return printEnvMode(cacheDir, opts.link)
	default:
		return shimMode(cacheDir, opts.dir, opts.link)
	}
}

func parseFlags() options {
	var opts options
	flag.StringVar(&opts.dir, "dir", ".", "directory to write the cgo link shim into")
	flag.StringVar(&opts.libDir, "lib-dir", "",
		"extract natives into <dir>/<platform>/ and skip writing the shim (vendor / go generate mode)")
	flag.StringVar(&opts.link, "link", "dynamic", "native link mode: dynamic or static")
	flag.StringVar(&opts.platformOverride, "platform", "",
		"release platform override (for example linux-x86_64-musl)")
	flag.BoolVar(&opts.printEnv, "print-env", false,
		"print CGO_CFLAGS/CGO_LDFLAGS shell exports instead of writing a shim")
	flag.BoolVar(&opts.force, "force", false, "force re-download even if the library is already cached")
	flag.Parse()
	return opts
}

// platformDir returns the alef platform directory name (e.g. "macos-arm64",
// "linux-x86_64", "windows-x86_64") matching the layout that ships in the
// `<assetPrefix>-go-v<version>-<os>-<arch>.tar.gz` release assets and the LDFLAGS paths
// baked into the binding package's cgo preamble.
func platformDir(override string) (string, error) {
	osName := runtime.GOOS
	if osName == "darwin" {
		osName = "macos"
	}

	if runtime.GOOS == "darwin" && runtime.GOARCH == "amd64" {
		return "", fmt.Errorf("unsupported platform: Intel macOS (x86_64) is not supported; only Apple Silicon (arm64) builds are published")
	}

	archName := runtime.GOARCH
	switch runtime.GOARCH {
	case "amd64":
		archName = "x86_64"
	case "arm64":
		// macOS arm64 stays "arm64" (alef's platform naming special-cases it);
		// all other platforms use "aarch64".
		if runtime.GOOS != "darwin" {
			archName = "aarch64"
		}
	}

	if osName == "" || archName == "" {
		return "", fmt.Errorf("unsupported platform: GOOS=%q GOARCH=%q", runtime.GOOS, runtime.GOARCH)
	}
	base := fmt.Sprintf("%s-%s", osName, archName)
	if override != "" {
		if override != base && !(runtime.GOOS == "linux" && override == base+"-musl") {
			return "", fmt.Errorf("invalid -platform %q for GOOS=%q GOARCH=%q", override, runtime.GOOS, runtime.GOARCH)
		}
		return override, nil
	}
	if runtime.GOOS == "linux" && hostUsesMusl() {
		return base + "-musl", nil
	}
	return base, nil
}

func hostUsesMusl() bool {
	if fileExists("/etc/alpine-release") {
		return true
	}
	matches, _ := filepath.Glob("/lib/ld-musl-*.so.1")
	if len(matches) > 0 {
		return true
	}
	out, _ := exec.Command("ldd", "--version").CombinedOutput()
	return strings.Contains(strings.ToLower(string(out)), "musl")
}

func libFilename(libName, goos string) string {
	switch goos {
	case "windows":
		return libName + ".dll"
	case "darwin":
		return "lib" + libName + ".dylib"
	default:
		return "lib" + libName + ".so"
	}
}

func staticLibFilename(libName, goos string) string {
	if goos == "windows" {
		return libName + ".lib"
	}
	return "lib" + libName + ".a"
}

func selectedLibFilename(link string) string {
	if link == "static" {
		return staticLibFilename(ffiLibName, runtime.GOOS)
	}
	return libFilename(ffiLibName, runtime.GOOS)
}

// nativeCacheDir isolates ABI-versioned libraries from older installs of the
// same module version. A Linux static refresh must never rewrite dynamic files.
func nativeCacheDir(platform, link string) (string, error) {
	base, err := os.UserCacheDir()
	if err != nil {
		return "", fmt.Errorf("resolve user cache dir: %w", err)
	}
	if runtime.GOOS == "linux" && link == "static" {
		platform += "-static"
	}
	return filepath.Join(base, crateName, "go", moduleVersion, "abi-1", platform), nil
}

func fileExists(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir()
}

// Hold the writer lock while inspecting a published Linux dynamic cache.
// Private staging directories are verified directly before publication.
func withNativePublicationLock(dir, link string, operation func() error) (err error) {
	if runtime.GOOS != "linux" || link != "dynamic" {
		return operation()
	}
	release, err := lockLinuxPublication(dir)
	if err != nil {
		return err
	}
	defer func() {
		if releaseErr := release(); releaseErr != nil {
			err = errors.Join(err, fmt.Errorf("release native publication lock: %w", releaseErr))
		}
	}()
	return operation()
}

func nativeLibraryAvailable(dir, link string) (bool, error) {
	if _, err := os.Stat(dir); os.IsNotExist(err) {
		return false, nil
	} else if err != nil {
		return false, err
	}
	var verificationErr error
	lockErr := withNativePublicationLock(dir, link, func() error {
		verificationErr = verifyNativeLibrary(dir, link)
		return nil
	})
	return verificationErr == nil && lockErr == nil, lockErr
}

func verifyPublishedNativeLibrary(dir, link string) error {
	return withNativePublicationLock(dir, link, func() error {
		return verifyNativeLibrary(dir, link)
	})
}

// A Linux dynamic link can require a second, versioned filename at startup.
func verifyNativeLibrary(dir, link string) error {
	path := filepath.Join(dir, selectedLibFilename(link))
	if !fileExists(path) {
		return fmt.Errorf("native library missing: %s", path)
	}
	if runtime.GOOS != "linux" || link != "dynamic" {
		return nil
	}

	info, err := os.Stat(path)
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("native library is not a regular file: %s", path)
	}
	object, err := elf.Open(path)
	if err != nil {
		return fmt.Errorf("open native ELF library %s: %w", path, err)
	}
	defer object.Close()
	names, err := readNativeSonames(object)
	if err != nil {
		return fmt.Errorf("read SONAME from %s: %w", path, err)
	}
	if len(names) == 0 {
		return nil // Older libraries need only the linker name.
	}
	name := names[0]
	if len(names) != 1 || name == "" || name == "." || name == ".." || filepath.Base(name) != name {
		return fmt.Errorf("invalid SONAME in %s: %q", path, names)
	}
	if name == filepath.Base(path) {
		return nil
	}
	alias := filepath.Join(dir, name)
	aliasInfo, err := os.Stat(alias)
	if err != nil {
		return fmt.Errorf("runtime library %s: %w", alias, err)
	}
	if !aliasInfo.Mode().IsRegular() || aliasInfo.Size() != info.Size() {
		return fmt.Errorf("runtime library %s does not match %s", alias, path)
	}
	if os.SameFile(info, aliasInfo) {
		return nil
	}
	// Vendor mode materializes the runtime name as a separate file.
	linkerHash, err := hashFile(path)
	if err != nil {
		return err
	}
	runtimeHash, err := hashFile(alias)
	if err != nil {
		return err
	}
	if !bytes.Equal(linkerHash, runtimeHash) {
		return fmt.Errorf("runtime library %s does not match %s", alias, path)
	}
	return nil
}

// DynString uses section headers; require that it sees the dynamic segment used by the loader.
func readNativeSonames(object *elf.File) ([]string, error) {
	section := object.SectionByType(elf.SHT_DYNAMIC)
	for _, segment := range object.Progs {
		if segment.Type == elf.PT_DYNAMIC &&
			(section == nil || section.Size == 0 || section.Offset != segment.Off || section.Size != segment.Filesz) {
			return nil, fmt.Errorf("ELF dynamic section does not match the dynamic segment")
		}
	}
	declared, err := object.DynValue(elf.DT_SONAME)
	if err != nil {
		return nil, err
	}
	if len(declared) == 0 {
		return nil, nil
	}
	names, err := object.DynString(elf.DT_SONAME)
	if err != nil {
		return nil, err
	}
	if len(names) != len(declared) {
		return nil, fmt.Errorf("ELF declares %d SONAME entries but only %d could be read", len(declared), len(names))
	}
	return names, nil
}

func hashFile(path string) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	digest := sha256.New()
	if _, err := io.Copy(digest, file); err != nil {
		return nil, err
	}
	return digest.Sum(nil), nil
}

// baseDownloadURL returns the release base URL, honoring the
// `XBERG_GO_NATIVE_BASE_URL` override env var for mirrors, air-gapped
// installs, or local testing.
func baseDownloadURL() string {
	if override := os.Getenv(envOverrideVar); override != "" {
		return strings.TrimSuffix(override, "/")
	}
	version := strings.TrimPrefix(moduleVersion, "v")
	return fmt.Sprintf("%s/releases/download/v%s", strings.TrimSuffix(repoURL, "/"), version)
}

// downloadAndVerify downloads the platform tarball, verifies it against its
// required `.sha256` sidecar, and extracts it into cacheDir.
func downloadAndVerify(cacheDir, platform, link string) error {
	version := strings.TrimPrefix(moduleVersion, "v")
	assetName := fmt.Sprintf("%s-go-v%s-%s.tar.gz", assetPrefix, version, platform)
	baseURL := baseDownloadURL()
	assetURL := fmt.Sprintf("%s/%s", baseURL, assetName)
	sumURL := assetURL + ".sha256"

	expectedSum, err := downloadChecksum(sumURL)
	if err != nil {
		return err
	}

	body, err := downloadBytes(assetURL)
	if err != nil {
		return err
	}

	actualSum := sha256Hex(body)
	if !strings.EqualFold(actualSum, expectedSum) {
		return fmt.Errorf(
			"checksum mismatch for %s: expected %s, got %s — the download is corrupted, please retry",
			assetURL, expectedSum, actualSum,
		)
	}

	if err := os.MkdirAll(cacheDir, 0o755); err != nil {
		return fmt.Errorf("mkdir %s: %w", cacheDir, err)
	}
	if runtime.GOOS == "linux" && link == "dynamic" {
		if err := installLinuxDynamic(bytes.NewReader(body), cacheDir); err != nil {
			return fmt.Errorf("install %s: %w", assetName, err)
		}
	} else if err := extractTarGz(bytes.NewReader(body), cacheDir); err != nil {
		return fmt.Errorf("extract %s: %w", assetName, err)
	}
	return nil
}

func installLinuxDynamic(src io.Reader, cacheDir string) error {
	return stageLinuxDynamic(cacheDir, func(stage string) error {
		return extractTarGz(src, stage)
	})
}

// Validate the library and runtime alias in a private directory before publication.
func stageLinuxDynamic(dest string, populate func(string) error) (err error) {
	workspace, err := os.MkdirTemp(dest, ".install-")
	if err != nil {
		return err
	}
	keepBackup := false
	defer func() {
		if !keepBackup {
			os.RemoveAll(workspace)
		}
	}()
	stage := filepath.Join(workspace, "stage")
	if err := os.Mkdir(stage, 0o700); err != nil {
		return err
	}
	if err := populate(stage); err != nil {
		return err
	}
	if err := verifyNativeLibrary(stage, "dynamic"); err != nil {
		return err
	}
	backup := filepath.Join(workspace, "backup")
	if err := os.Mkdir(backup, 0o700); err != nil {
		return err
	}
	release, err := lockLinuxPublication(dest)
	if err != nil {
		return err
	}
	defer func() {
		if releaseErr := release(); releaseErr != nil {
			err = errors.Join(err, fmt.Errorf("release native publication lock: %w", releaseErr))
		}
	}()
	if err := checkLinuxLoaderAliasTransition(stage, dest); err != nil {
		return err
	}
	publishErr, rollbackErr := publishLinuxDynamic(stage, dest, backup, os.Rename)
	if rollbackErr != nil {
		keepBackup = true
		return errors.Join(publishErr, fmt.Errorf("restore native cache; remaining backups in %s: %w", backup, rollbackErr))
	}
	return publishErr
}

// Preserve generated loader aliases that point at the linker name. Replacing
// that file would silently redirect an old ABI's runtime name to the new ABI.
func checkLinuxLoaderAliasTransition(stage, dest string) error {
	linker := selectedLibFilename("dynamic")
	prefix := linker + "."
	entries, err := os.ReadDir(dest)
	if err != nil {
		return err
	}
	var soname string
	inspected := false
	for _, entry := range entries {
		version, ok := strings.CutPrefix(entry.Name(), prefix)
		if !ok || version == "" || strings.Trim(version, "0123456789") != "" || entry.Type()&os.ModeSymlink == 0 {
			continue
		}
		path := filepath.Join(dest, entry.Name())
		target, err := os.Readlink(path)
		if err != nil {
			return err
		}
		if target != linker && target != "./"+linker {
			continue
		}
		if !inspected {
			object, err := elf.Open(filepath.Join(stage, linker))
			if err != nil {
				return err
			}
			names, err := readNativeSonames(object)
			object.Close()
			if err != nil {
				return err
			}
			if len(names) == 1 {
				soname = names[0]
			}
			inspected = true
		}
		if entry.Name() != soname {
			return fmt.Errorf("publishing would retarget %s to a different FFI ABI; use a clean native directory", path)
		}
	}
	return nil
}

// Back up the entire set before replacing live entries, then publish the linker
// name last. Renames are atomic per file, but readers can still observe a refresh
// in progress. This rolls back a returned error, not process or machine failure.
func publishLinuxDynamic(stage, cacheDir, backup string, rename func(string, string) error) (publishErr, rollbackErr error) {
	entries, err := os.ReadDir(stage)
	if err != nil {
		return err, nil
	}
	linker := selectedLibFilename("dynamic")
	names := make([]string, 0, len(entries))
	for _, entry := range entries {
		if !entry.IsDir() && !isNativePublicationLock(entry.Name()) && entry.Name() != linker {
			names = append(names, entry.Name())
		}
	}
	names = append(names, linker)

	hadPrevious := make(map[string]bool, len(names))
	for _, name := range names {
		live := filepath.Join(cacheDir, name)
		info, err := os.Lstat(live)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return err, nil
		}
		if !info.Mode().IsRegular() && info.Mode()&os.ModeSymlink == 0 {
			return fmt.Errorf("cannot replace non-library cache entry %s", live), nil
		}
		if err := backUpNativeCacheEntry(live, filepath.Join(backup, name), info.Mode()); err != nil {
			return fmt.Errorf("back up cache entry: %w", err), nil
		}
		hadPrevious[name] = true
	}

	for index, name := range names {
		if err := rename(filepath.Join(stage, name), filepath.Join(cacheDir, name)); err != nil {
			for previous := index - 1; previous >= 0; previous-- {
				name := names[previous]
				live := filepath.Join(cacheDir, name)
				var restoreErr error
				if hadPrevious[name] {
					restoreErr = rename(filepath.Join(backup, name), live)
				} else {
					restoreErr = os.Remove(live)
				}
				rollbackErr = errors.Join(rollbackErr, restoreErr)
			}
			return fmt.Errorf("publish cache entry: %w", err), rollbackErr
		}
	}
	return nil, nil
}

// On Linux, Link preserves a symlink itself without following it. Copy the
// entry when the filesystem or its permissions rule out hard links.
func backUpNativeCacheEntry(live, backup string, mode os.FileMode) error {
	if err := os.Link(live, backup); err == nil {
		return nil
	}
	if mode&os.ModeSymlink != 0 {
		target, err := os.Readlink(live)
		if err != nil {
			return err
		}
		return os.Symlink(target, backup)
	}
	file, err := os.Open(live)
	if err != nil {
		return err
	}
	defer file.Close()
	return writeExtractedFile(backup, file, int64(mode.Perm()))
}

func downloadChecksum(sumURL string) (string, error) {
	body, err := downloadBytes(sumURL)
	if err != nil {
		return "", fmt.Errorf("download sha256 sidecar %s: %w (the .sha256 sidecar is required)", sumURL, err)
	}
	fields := strings.Fields(string(body))
	if len(fields) == 0 {
		return "", fmt.Errorf("sha256 sidecar %s is empty", sumURL)
	}
	return strings.ToLower(fields[0]), nil
}

func downloadBytes(url string) ([]byte, error) {
	resp, err := http.Get(url) //nolint:gosec,noctx // release asset URL, not user-controlled input
	if err != nil {
		return nil, fmt.Errorf("GET %s: %w", url, err)
	}
	defer resp.Body.Close()

	if resp.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("GET %s: HTTP %d", url, resp.StatusCode)
	}
	return io.ReadAll(resp.Body)
}

func sha256Hex(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

// extractTarGz extracts a gzip-compressed tarball into dstDir, flattening
// any leading directory components from each entry's name.
func extractTarGz(src io.Reader, dstDir string) error {
	gzr, err := gzip.NewReader(src)
	if err != nil {
		return err
	}
	defer gzr.Close()

	tr := tar.NewReader(gzr)
	for {
		header, err := tr.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			return err
		}

		// Root directory metadata in a conventional tar archive has no file to extract.
		if header.Typeflag == tar.TypeDir && filepath.Clean(header.Name) == "." {
			continue
		}
		name, err := archiveBasename(header.Name)
		if err != nil {
			return err
		}
		root := filepath.Clean(dstDir)
		targetPath := filepath.Join(root, name)
		if targetPath == root || filepath.Dir(targetPath) != root {
			return fmt.Errorf("archive entry %q is not a direct child of %s", header.Name, root)
		}
		switch header.Typeflag {
		case tar.TypeReg:
			if err := writeExtractedFile(targetPath, tr, header.Mode); err != nil {
				return err
			}
		case tar.TypeDir:
			if err := makeExtractedDirectory(targetPath, os.FileMode(header.Mode)); err != nil {
				return err
			}
		case tar.TypeSymlink:
			// The library's SONAME, which the linked program looks up at run time.
			linkName, err := archiveBasename(header.Linkname)
			if err != nil {
				return err
			}
			if err := os.Remove(targetPath); err != nil && !os.IsNotExist(err) {
				return err
			}
			if err := os.Symlink(linkName, targetPath); err != nil {
				return err
			}
		}
	}
	return nil
}

func archiveBasename(archivePath string) (string, error) {
	name := filepath.Base(archivePath)
	if name == "." || !filepath.IsLocal(name) || strings.ContainsRune(name, 0) ||
		(runtime.GOOS == "windows" && strings.TrimRight(name, " .") != name) {
		return "", fmt.Errorf("invalid archive basename for %q", archivePath)
	}
	return name, nil
}

func makeExtractedDirectory(path string, mode os.FileMode) error {
	info, err := os.Lstat(path)
	if os.IsNotExist(err) {
		return os.Mkdir(path, mode)
	}
	if err != nil {
		return err
	}
	if !info.IsDir() {
		return fmt.Errorf("archive directory destination is not a directory: %s", path)
	}
	return nil
}

func writeExtractedFile(targetPath string, r io.Reader, mode int64) error {
	info, err := os.Lstat(targetPath)
	if err == nil && !info.Mode().IsRegular() {
		return fmt.Errorf("archive file destination is not a regular file: %s", targetPath)
	}
	if err != nil && !os.IsNotExist(err) {
		return err
	}
	f, err := os.OpenFile(targetPath, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, os.FileMode(mode))
	if err != nil {
		return err
	}
	_, copyErr := io.Copy(f, r)
	return errors.Join(copyErr, f.Close())
}

// vendorMode extracts natives into <libDir>/<platform>/ for a writable
// checkout (used by `go generate` via generate.go) and skips the shim
// entirely — the checkout's own cgo preamble already points at
// `${SRCDIR}/.lib/<platform>`.
func vendorMode(cacheDir, libDir, platform, link string) error {
	dest := filepath.Join(libDir, platform)
	if err := os.MkdirAll(dest, 0o755); err != nil {
		return fmt.Errorf("mkdir %s: %w", dest, err)
	}

	if runtime.GOOS == "linux" && link == "dynamic" {
		if err := stageLinuxDynamic(dest, func(stage string) error {
			// Release the source lock before stageLinuxDynamic acquires the
			// destination lock, including when both paths identify the same cache.
			return withNativePublicationLock(cacheDir, link, func() error {
				if err := verifyNativeLibrary(cacheDir, link); err != nil {
					return fmt.Errorf("verify source cache: %w", err)
				}
				return copyNativeFiles(cacheDir, stage, link)
			})
		}); err != nil {
			return fmt.Errorf("refresh vendored native library: %w", err)
		}
	} else {
		if err := copyNativeFiles(cacheDir, dest, link); err != nil {
			return err
		}
		if err := verifyNativeLibrary(dest, link); err != nil {
			return fmt.Errorf("verify vendored library: %w", err)
		}
	}
	fmt.Printf("Vendored native library into %s\n", dest)
	return nil
}

// Lock metadata belongs to the destination, never to the native library set.
// Replacing a persistent lock file would let another writer lock a new inode.
func isNativePublicationLock(name string) bool {
	return strings.EqualFold(name, ".xberg-publish-lock") ||
		strings.EqualFold(name, ".xberg-publish-lock-dir")
}

func copyNativeFiles(cacheDir, dest, link string) error {
	entries, err := os.ReadDir(cacheDir)
	if err != nil {
		return fmt.Errorf("read cache dir %s: %w", cacheDir, err)
	}
	for _, entry := range entries {
		if entry.IsDir() || isNativePublicationLock(entry.Name()) {
			continue
		}
		if link == "static" && entry.Name() != selectedLibFilename(link) && entry.Name() != "native-static-libs.txt" {
			continue
		}
		if err := copyFile(filepath.Join(cacheDir, entry.Name()), filepath.Join(dest, entry.Name())); err != nil {
			return fmt.Errorf("vendor %s: %w", entry.Name(), err)
		}
	}

	return nil
}

func copyFile(src, dst string) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()

	out, err := os.Create(dst)
	if err != nil {
		return err
	}
	_, copyErr := io.Copy(out, in)
	return errors.Join(copyErr, out.Close())
}

// printEnvMode prints shell export lines for CGO_CFLAGS/CGO_LDFLAGS pointing
// at the cache directory, for consumers that prefer to wire cgo flags
// themselves instead of using the generated shim.
func printEnvMode(cacheDir, link string) error {
	flags, err := linkerFlags(cacheDir, link, true)
	if err != nil {
		return err
	}
	fmt.Printf("export CGO_LDFLAGS=%q\n", flags)
	return nil
}

// shimMode detects the target package in dir and writes the machine-local
// cgo link shim into it.
func shimMode(cacheDir, dir, link string) error {
	pkg := detectPackageName(dir)

	shimPath := filepath.Join(dir, shimFilename)
	content, err := renderShim(pkg, cacheDir, dir, link)
	if err != nil {
		return fmt.Errorf("render shim: %w", err)
	}
	if err := os.WriteFile(shimPath, []byte(content), 0o644); err != nil {
		return fmt.Errorf("write %s: %w", shimPath, err)
	}
	if !fileExists(shimPath) {
		return fmt.Errorf("shim was not written: %s", shimPath)
	}

	if runtime.GOOS == "windows" && link == "dynamic" {
		if err := copyWindowsDLL(cacheDir, dir); err != nil {
			return fmt.Errorf("copy windows DLL: %w", err)
		}
	}

	fmt.Printf("Wrote %s (package %s)\n", shimPath, pkg)
	fmt.Println("Next steps:")
	fmt.Printf("  - add %q to your .gitignore — it is machine-local and must not be committed\n", shimFilename)
	fmt.Println("  - re-run `cmd/setup` after upgrading this module's version")
	return nil
}

// detectPackageName determines the Go package name of dir: first via `go
// list`, then by parsing an existing .go file with go/parser, finally
// falling back to "main".
func detectPackageName(dir string) string {
	if pkg, err := goListPackageName(dir); err == nil && pkg != "" {
		return pkg
	}
	if pkg, err := parsePackageNameFromFile(dir); err == nil && pkg != "" {
		return pkg
	}
	return "main"
}

func goListPackageName(dir string) (string, error) {
	cmd := exec.Command("go", "list", "-f", "{{.Name}}")
	cmd.Dir = dir
	out, err := cmd.Output()
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(string(out)), nil
}

func parsePackageNameFromFile(dir string) (string, error) {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return "", err
	}
	fset := token.NewFileSet()
	for _, entry := range entries {
		if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".go") || strings.HasSuffix(entry.Name(), "_test.go") {
			continue
		}
		path := filepath.Join(dir, entry.Name())
		file, err := parser.ParseFile(fset, path, nil, parser.PackageClauseOnly)
		if err != nil {
			continue
		}
		if file.Name != nil && file.Name.Name != "" {
			return file.Name.Name, nil
		}
	}
	return "", fmt.Errorf("no parseable .go file found in %s", dir)
}

// renderShim renders the cgo link shim source. On windows the `-rpath`
// linker flag (not supported the same way) is omitted; copyWindowsDLL places
// the DLL next to dir instead, and callers are told to update PATH.
//
// If dir happens to resolve to the binding package's own directory (a
// self-import), the compiler reports that the normal way — as an import
// cycle — when the shim is built; that's clear enough on its own and doesn't
// need a bespoke check here (there's no reliable way to detect it from
// inside a running `go run` process: os.Getwd() reports the caller's working
// directory, not this package's own source location).
func renderShim(pkg, cacheDir, dir, link string) (string, error) {
	var b strings.Builder
	fmt.Fprintf(&b, "// Code generated by %s cmd/setup — machine-local, DO NOT COMMIT (add to .gitignore).\n", crateName)
	fmt.Fprintf(&b, "package %s\n\n", pkg)

	flags, err := linkerFlags(cacheDir, link, false)
	if err != nil {
		return "", err
	}
	fmt.Fprint(&b, "/*\n")
	fmt.Fprintf(&b, "#cgo LDFLAGS: %s\n", flags)
	fmt.Fprint(&b, "*/\n")
	fmt.Fprint(&b, "import \"C\"\n\n")
	fmt.Fprintf(&b, "import %s %q\n\n", bindingImportName, bindingImportPath)
	fmt.Fprint(&b, "// Compile-time guard: fails after a module upgrade until setup is re-run.\n")
	fmt.Fprintf(&b, "var _ = %s.RequireNativeSetup_%s\n", bindingImportName, versionIdent)
	return b.String(), nil
}

func linkerFlags(cacheDir, link string, includeDynamicLibrary bool) (string, error) {
	if link == "static" {
		staticDir, err := prepareStaticLinkDir(cacheDir)
		if err != nil {
			return "", err
		}
		archive := filepath.Join(staticDir, staticLibFilename(ffiLibName, runtime.GOOS))
		nativeFlags, err := readNativeStaticLibs(cacheDir)
		if err != nil {
			return "", err
		}
		return fmt.Sprintf("-L%q %q %s", staticDir, archive, nativeFlags), nil
	}
	if runtime.GOOS == "windows" {
		if includeDynamicLibrary {
			return fmt.Sprintf("-L%q -l%s", cacheDir, ffiLibName), nil
		}
		return fmt.Sprintf("-L%q", cacheDir), nil
	}
	if includeDynamicLibrary {
		return fmt.Sprintf("-L%q -Wl,-rpath,%q -l%s", cacheDir, cacheDir, ffiLibName), nil
	}
	return fmt.Sprintf("-L%q -Wl,-rpath,%q", cacheDir, cacheDir), nil
}

func prepareStaticLinkDir(cacheDir string) (string, error) {
	staticDir := filepath.Join(cacheDir, "static")
	if err := os.MkdirAll(staticDir, 0o755); err != nil {
		return "", fmt.Errorf("mkdir static link directory %s: %w", staticDir, err)
	}
	name := staticLibFilename(ffiLibName, runtime.GOOS)
	if err := copyFile(filepath.Join(cacheDir, name), filepath.Join(staticDir, name)); err != nil {
		return "", fmt.Errorf("prepare static archive %s: %w", name, err)
	}
	return staticDir, nil
}

func readNativeStaticLibs(cacheDir string) (string, error) {
	path := filepath.Join(cacheDir, "native-static-libs.txt")
	content, err := os.ReadFile(path)
	if err != nil {
		return "", fmt.Errorf("read static native linker flags %s: %w", path, err)
	}
	flags := cleanLinkerFlags(string(content))
	if flags == "" {
		return "", fmt.Errorf("static native linker flags file is empty: %s", path)
	}
	return flags, nil
}

// escapeSequence matches one terminal escape sequence: CSI (ESC [ ... final
// byte), OSC (ESC ] ... ended by BEL or ESC \, or by the end of the input),
// or any other two-byte ESC sequence. alef's publish build strips the same set from the rustc note.
var escapeSequence = regexp.MustCompile(`\x1b(?:\[[0-?]*[ -/]*[@-~]|\](?s:.*?)(?:\x07|\x1b\\|\z)|[0-~])`)

// cleanLinkerFlags removes terminal escape sequences and the remaining control
// characters from rustc's note and joins what is left into one line. It works
// on bytes, so bytes that are not valid UTF-8 pass through unchanged. A colored
// note such as "-lc\x1b[0m" would otherwise reach #cgo LDFLAGS as a malformed
// argument.
func cleanLinkerFlags(text string) string {
	text = escapeSequence.ReplaceAllString(text, "")
	kept := make([]byte, 0, len(text))
	for i := 0; i < len(text); i++ {
		switch b := text[i]; {
		case b == '\t' || b == '\n' || b == '\v' || b == '\f' || b == '\r':
			kept = append(kept, ' ')
		case b < 0x20 || b == 0x7f:
		default:
			kept = append(kept, b)
		}
	}
	return strings.Join(strings.Fields(string(kept)), " ")
}

// copyWindowsDLL copies the native DLL from cacheDir next to dir and prints
// PATH guidance, since windows LDFLAGS don't support an rpath-equivalent.
func copyWindowsDLL(cacheDir, dir string) error {
	dllName := libFilename(ffiLibName, "windows")
	src := filepath.Join(cacheDir, dllName)
	dst := filepath.Join(dir, dllName)
	if err := copyFile(src, dst); err != nil {
		return fmt.Errorf("copy %s to %s: %w", src, dst, err)
	}
	fmt.Printf("Copied %s next to %s.\n", dllName, dir)
	fmt.Println("On Windows, ensure this directory (or the cache directory below) is on PATH at runtime:")
	fmt.Printf("  %s\n", cacheDir)
	return nil
}
