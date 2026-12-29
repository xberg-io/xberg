package main

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"debug/elf"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestLinuxSetupRequiresMatchingRuntimeName(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux loader contract")
	}
	t.Run("rollback after publication failure", testLinuxDynamicPublicationRollback)
	t.Run("preserve publication lock inode", testLinuxPublicationLockIsNotCopiedOrReplaced)
	t.Run("read-only native cache", testLinuxReadOnlyNativeCache)
	cc, err := exec.LookPath("cc")
	if err != nil {
		t.Skip("a native C compiler is required to make the ELF fixture")
	}
	sectionless := &elf.File{Progs: []*elf.Prog{{ProgHeader: elf.ProgHeader{Type: elf.PT_DYNAMIC, Off: 16, Filesz: 32}}}}
	if _, err := readNativeSonames(sectionless); err == nil {
		t.Fatal("an ELF dynamic segment without section metadata was accepted")
	}
	sectionless.Sections = []*elf.Section{{SectionHeader: elf.SectionHeader{Type: elf.SHT_DYNAMIC, Offset: 16}}}
	if _, err := readNativeSonames(sectionless); err == nil {
		t.Fatal("an empty dynamic section for a nonempty ELF dynamic segment was accepted")
	}
	dir := t.TempDir()
	lib := selectedLibFilename("dynamic")
	name := lib + ".42"
	path := filepath.Join(dir, lib)
	cmd := exec.Command(cc, "-shared", "-Wl,-soname,"+name, "-x", "c", "-", "-o", path)
	cmd.Stdin = strings.NewReader("int binding_fixture(void) { return 42; }")
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("build ELF fixture: %v\n%s", err, output)
	}
	library, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := verifyNativeLibrary(dir, "dynamic"); err == nil || !strings.Contains(err.Error(), name) {
		t.Fatalf("linker file alone was accepted: %v", err)
	}

	alias := filepath.Join(dir, name)
	different := bytes.Clone(library)
	different[len(different)-1] ^= 1
	if err := os.WriteFile(alias, different, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := verifyNativeLibrary(dir, "dynamic"); err == nil || !strings.Contains(err.Error(), "does not match") {
		t.Fatalf("wrong runtime library was accepted: %v", err)
	}

	bad := nativeArchive(t, lib, library, "")
	if err := installLinuxDynamic(bytes.NewReader(bad), dir); err == nil {
		t.Fatal("an incomplete download was accepted using a stale cache entry")
	}
	if got, err := os.ReadFile(alias); err != nil || !bytes.Equal(got, different) {
		t.Fatalf("an incomplete download modified the cache: %v", err)
	}

	good := nativeArchive(t, lib, library, name)
	if err := installLinuxDynamic(bytes.NewReader(good), dir); err != nil {
		t.Fatal(err)
	}
	if err := verifyNativeLibrary(dir, "dynamic"); err != nil {
		t.Fatal(err)
	}
	vendor := t.TempDir()
	if err := vendorMode(dir, vendor, "linux-fixture", "dynamic"); err != nil {
		t.Fatalf("a copied runtime library must also pass verification: %v", err)
	}
	vendoredPath := filepath.Join(vendor, "linux-fixture", lib)
	previous, err := os.Stat(vendoredPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := vendorMode(dir, vendor, "linux-fixture", "dynamic"); err != nil {
		t.Fatalf("refresh a valid vendored library: %v", err)
	}
	refreshed, err := os.Stat(vendoredPath)
	if err != nil || os.SameFile(previous, refreshed) {
		t.Fatalf("vendored library was not replaced as a complete file: %v", err)
	}

	// Local shell staging can leave an older versioned name pointing at the
	// linker file. Vendoring a different ABI must leave that installation intact.
	staleAlias := vendoredPath + ".41"
	if err := os.Symlink(lib, staleAlias); err != nil {
		t.Fatal(err)
	}
	if err := vendorMode(dir, vendor, "linux-fixture", "dynamic"); err == nil || !strings.Contains(err.Error(), "retarget") {
		t.Fatalf("vendoring did not reject a change to the old loader name: %v", err)
	}
	afterRefusal, err := os.Stat(vendoredPath)
	if err != nil || !os.SameFile(refreshed, afterRefusal) {
		t.Fatalf("refused ABI transition changed the live linker file: %v", err)
	}
	if target, err := os.Readlink(staleAlias); err != nil || target != lib {
		t.Fatalf("refused ABI transition changed the old alias: %q, %v", target, err)
	}
}

func TestLinuxCacheInspectionHoldsPublicationLock(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux publication contract")
	}
	dir := t.TempDir()
	blocked := make(chan struct{})
	acquired := make(chan func() error, 1)
	failed := make(chan error, 1)
	err := withNativePublicationLock(dir, "dynamic", func() error {
		go func() {
			release, err := lockLinuxPublicationWithWait(dir, func() { close(blocked) })
			if err != nil {
				failed <- err
				return
			}
			acquired <- release
		}()
		select {
		case <-blocked:
			return nil
		case release := <-acquired:
			_ = release()
			t.Fatal("writer acquired while cache inspection held the lock")
		case err := <-failed:
			t.Fatal(err)
		case <-time.After(5 * time.Second):
			t.Fatal("writer did not attempt the lock")
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	select {
	case release := <-acquired:
		if err := release(); err != nil {
			t.Fatal(err)
		}
	case err := <-failed:
		t.Fatal(err)
	case <-time.After(5 * time.Second):
		t.Fatal("writer did not acquire the released lock")
	}
	available, err := nativeLibraryAvailable(dir, "dynamic")
	if err != nil || available {
		t.Fatalf("empty cache availability = %v, %v", available, err)
	}
}

func TestLinuxPublicationWritersSerialize(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux publication contract")
	}
	dest := t.TempDir()
	release, err := lockLinuxPublication(dest)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if release != nil {
			_ = release()
		}
	}()
	blocked := make(chan struct{})
	acquired := make(chan func() error, 1)
	failed := make(chan error, 1)
	go func() {
		release, err := lockLinuxPublicationWithWait(dest, func() { close(blocked) })
		if err != nil {
			failed <- err
			return
		}
		acquired <- release
	}()
	select {
	case <-blocked:
		// The second writer has actually attempted and failed to acquire.
	case second := <-acquired:
		_ = second()
		t.Fatal("second writer acquired the lock before the first released it")
	case err := <-failed:
		t.Fatal(err)
	case <-time.After(5 * time.Second):
		t.Fatal("second writer did not attempt the lock")
	}
	select {
	case second := <-acquired:
		_ = second()
		t.Fatal("second writer acquired the lock while the first held it")
	default:
	}
	if err := release(); err != nil {
		t.Fatal(err)
	}
	release = nil
	select {
	case second := <-acquired:
		if err := second(); err != nil {
			t.Fatal(err)
		}
	case err := <-failed:
		t.Fatal(err)
	case <-time.After(5 * time.Second):
		t.Fatal("second writer did not acquire the released lock")
	}
}

func TestLinuxPublicationLockProcessExitHelper(t *testing.T) {
	dest := os.Getenv("XBERG_TEST_PUBLICATION_LOCK_EXIT")
	if dest == "" {
		return
	}
	release, err := lockLinuxPublication(dest)
	if err != nil {
		t.Fatal(err)
	}
	defer release()
	// os.Exit skips deferred calls. The OS must close the lock.
	os.Exit(0)
}

func TestLinuxPublicationLockReleasedOnProcessExit(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux publication contract")
	}
	dest := t.TempDir()
	child := exec.Command(os.Args[0], "-test.run=^TestLinuxPublicationLockProcessExitHelper$")
	child.Env = append(os.Environ(), "XBERG_TEST_PUBLICATION_LOCK_EXIT="+dest)
	if output, err := child.CombinedOutput(); err != nil {
		t.Fatalf("lock holder failed: %v: %s", err, output)
	}
	release, err := lockLinuxPublicationWithWait(dest, func() {
		t.Fatal("lock remained held after the writer exited")
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := release(); err != nil {
		t.Fatal(err)
	}
}

func testLinuxReadOnlyNativeCache(t *testing.T) {
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	for _, existingLock := range []bool{false, true} {
		name := "missing lock file"
		if existingLock {
			name = "read-only legacy lock file"
		}
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			library := filepath.Join(dir, selectedLibFilename("dynamic"))
			// Use a normal Linux test executable as an ELF fixture. The cache
			// verifier accepts ELF files without a SONAME.
			if err := copyFile(executable, library); err != nil {
				t.Fatal(err)
			}
			if err := os.Chmod(library, 0o444); err != nil {
				t.Fatal(err)
			}
			lock := filepath.Join(dir, ".xberg-publish-lock")
			var before os.FileInfo
			if existingLock {
				if err := os.WriteFile(lock, []byte("legacy"), 0o444); err != nil {
					t.Fatal(err)
				}
				before, err = os.Stat(lock)
				if err != nil {
					t.Fatal(err)
				}
			}
			if err := os.Chmod(dir, 0o555); err != nil {
				t.Fatal(err)
			}
			defer os.Chmod(dir, 0o700)

			available, err := nativeLibraryAvailable(dir, "dynamic")
			if err != nil || !available {
				t.Fatalf("read-only cache unavailable: %v, %v", available, err)
			}
			if err := verifyPublishedNativeLibrary(dir, "dynamic"); err != nil {
				t.Fatalf("verify read-only cache: %v", err)
			}
			if existingLock {
				after, err := os.Stat(lock)
				if err != nil || !os.SameFile(before, after) {
					t.Fatalf("legacy lock changed: %v", err)
				}
				data, err := os.ReadFile(lock)
				if err != nil || string(data) != "legacy" {
					t.Fatalf("legacy lock contents changed: %q, %v", data, err)
				}
			} else if _, err := os.Lstat(lock); !os.IsNotExist(err) {
				t.Fatalf("read-only inspection created lock metadata: %v", err)
			}
		})
	}
}

func testLinuxPublicationLockIsNotCopiedOrReplaced(t *testing.T) {
	root := t.TempDir()
	cache := filepath.Join(root, "cache")
	stage := filepath.Join(root, "stage")
	live := filepath.Join(root, "live")
	backup := filepath.Join(root, "backup")
	for _, dir := range []string{cache, stage, live, backup} {
		if err := os.Mkdir(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	lockNames := []string{".xberg-publish-lock", ".xberg-publish-lock-dir"}
	linker := selectedLibFilename("dynamic")
	for _, name := range append([]string{linker}, lockNames...) {
		if err := os.WriteFile(filepath.Join(cache, name), []byte("cache"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if err := copyNativeFiles(cache, stage, "dynamic"); err != nil {
		t.Fatal(err)
	}
	for _, name := range lockNames {
		if _, err := os.Lstat(filepath.Join(stage, name)); !os.IsNotExist(err) {
			t.Fatalf("copied publication lock %s: %v", name, err)
		}
	}
	// Legacy metadata must survive publication even though Linux now locks
	// the directory inode rather than either of these files.
	legacy := make(map[string]os.FileInfo)
	for _, name := range lockNames {
		path := filepath.Join(live, name)
		if err := os.WriteFile(path, []byte("legacy"), 0o444); err != nil {
			t.Fatal(err)
		}
		info, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		legacy[name] = info
	}
	release, err := lockLinuxPublication(live)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if release != nil {
			_ = release()
		}
	}()
	before, err := os.Stat(live)
	if err != nil {
		t.Fatal(err)
	}
	// A caller may supply a stage without going through copyNativeFiles.
	for _, name := range lockNames {
		if err := os.WriteFile(filepath.Join(stage, name), []byte("staged"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	publishErr, rollbackErr := publishLinuxDynamic(stage, live, backup, os.Rename)
	if publishErr != nil || rollbackErr != nil {
		t.Fatalf("publish error = %v, rollback error = %v", publishErr, rollbackErr)
	}
	after, err := os.Stat(live)
	if err != nil || !os.SameFile(before, after) {
		t.Fatalf("publication replaced the locked directory inode: %v", err)
	}
	for _, name := range lockNames {
		path := filepath.Join(live, name)
		info, err := os.Stat(path)
		if err != nil || !os.SameFile(legacy[name], info) {
			t.Fatalf("publication replaced legacy lock %s: %v", name, err)
		}
		data, err := os.ReadFile(path)
		if err != nil || string(data) != "legacy" {
			t.Fatalf("publication changed legacy lock %s: %q, %v", name, data, err)
		}
	}
	// Verify the directory remains locked after publication.
	blocked := make(chan struct{})
	acquired := make(chan func() error)
	failed := make(chan error, 1)
	done := make(chan struct{})
	defer close(done)
	go func() {
		other, err := lockLinuxPublicationWithWait(live, func() { close(blocked) })
		if err != nil {
			failed <- err
			return
		}
		select {
		case acquired <- other:
		case <-done:
			_ = other()
		}
	}()
	select {
	case <-blocked:
	case other := <-acquired:
		_ = other()
		t.Fatal("publication released the directory lock")
	case err := <-failed:
		t.Fatal(err)
	case <-time.After(5 * time.Second):
		t.Fatal("contender did not attempt the directory lock")
	}
	if err := release(); err != nil {
		t.Fatal(err)
	}
	release = nil
	select {
	case other := <-acquired:
		if err := other(); err != nil {
			t.Fatal(err)
		}
	case err := <-failed:
		t.Fatal(err)
	case <-time.After(5 * time.Second):
		t.Fatal("contender did not acquire the released directory lock")
	}
	if data, err := os.ReadFile(filepath.Join(live, linker)); err != nil || string(data) != "cache" {
		t.Fatalf("native library was not published: %q, %v", data, err)
	}
}

func testLinuxDynamicPublicationRollback(t *testing.T) {
	root := t.TempDir()
	stage := filepath.Join(root, "stage")
	live := filepath.Join(root, "live")
	backup := filepath.Join(root, "backup")
	for _, dir := range []string{stage, live, backup} {
		if err := os.Mkdir(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	linker := selectedLibFilename("dynamic")
	runtimeName := linker + ".1"
	for _, dir := range []string{stage, live} {
		if err := os.WriteFile(filepath.Join(dir, runtimeName), []byte(filepath.Base(dir)), 0o644); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(runtimeName, filepath.Join(dir, linker)); err != nil {
			t.Fatal(err)
		}
	}
	newFile := "release-notes.txt"
	if err := os.WriteFile(filepath.Join(stage, newFile), []byte("new"), 0o644); err != nil {
		t.Fatal(err)
	}
	publishErr, rollbackErr := publishLinuxDynamic(stage, live, backup, func(from, to string) error {
		if from == filepath.Join(stage, linker) {
			return os.ErrPermission
		}
		return os.Rename(from, to)
	})
	if publishErr == nil || rollbackErr != nil {
		t.Fatalf("publication error = %v, rollback error = %v", publishErr, rollbackErr)
	}
	if data, err := os.ReadFile(filepath.Join(live, linker)); err != nil || string(data) != "live" {
		t.Fatalf("previous runtime contents were not restored: got %q, %v", data, err)
	}
	if _, err := os.Stat(filepath.Join(live, newFile)); !os.IsNotExist(err) {
		t.Fatalf("new release file remained after rollback: %v", err)
	}
}

func nativeArchive(t *testing.T, lib string, contents []byte, soname string) []byte {
	t.Helper()
	var output bytes.Buffer
	gz := gzip.NewWriter(&output)
	tw := tar.NewWriter(gz)
	if err := tw.WriteHeader(&tar.Header{Name: "./", Mode: 0o755, Typeflag: tar.TypeDir}); err != nil {
		t.Fatal(err)
	}
	if err := tw.WriteHeader(&tar.Header{Name: "release/lib/" + lib, Mode: 0o644, Size: int64(len(contents))}); err != nil {
		t.Fatal(err)
	}
	if _, err := tw.Write(contents); err != nil {
		t.Fatal(err)
	}
	if soname != "" {
		if err := tw.WriteHeader(&tar.Header{
			Name: "release/lib/" + soname, Linkname: lib, Typeflag: tar.TypeSymlink, Mode: 0o777,
		}); err != nil {
			t.Fatal(err)
		}
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	if err := gz.Close(); err != nil {
		t.Fatal(err)
	}
	return output.Bytes()
}

func TestLinuxSetupAcceptsUnversionedRuntime(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("Linux loader contract")
	}
	cc, err := exec.LookPath("cc")
	if err != nil {
		t.Skip("a native C compiler is required to make the ELF fixture")
	}
	for _, soname := range []string{"", selectedLibFilename("dynamic")} {
		t.Run("SONAME="+soname, func(t *testing.T) {
			dir := t.TempDir()
			path := filepath.Join(dir, selectedLibFilename("dynamic"))
			args := []string{"-shared", "-x", "c", "-", "-o", path}
			if soname != "" {
				args = append(args, "-Wl,-soname,"+soname)
			}
			cmd := exec.Command(cc, args...)
			cmd.Stdin = strings.NewReader("int binding_fixture(void) { return 42; }")
			if output, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("build ELF fixture: %v\n%s", err, output)
			}
			if err := verifyNativeLibrary(dir, "dynamic"); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestNativeCacheSeparatesABIAndLinuxLinkMode(t *testing.T) {
	base, err := os.UserCacheDir()
	if err != nil {
		t.Fatal(err)
	}
	for _, link := range []string{"dynamic", "static"} {
		platform := "fixture"
		wantPlatform := platform
		if runtime.GOOS == "linux" && link == "static" {
			wantPlatform += "-static"
		}
		dir, err := nativeCacheDir(platform, link)
		want := filepath.Join(base, crateName, "go", moduleVersion, "abi-1", wantPlatform)
		if err != nil || dir != want {
			t.Fatalf("%s cache: got %q, %v; want %q", link, dir, err, want)
		}
	}
}

func TestArchiveBasenameRequiresAFileName(t *testing.T) {
	if name, err := archiveBasename("release/lib/library.so"); err != nil || name != "library.so" {
		t.Fatalf("nested file: got %q, %v", name, err)
	}
	if _, err := archiveBasename(""); err == nil {
		t.Fatal("an unnamed archive entry was accepted")
	}
}
