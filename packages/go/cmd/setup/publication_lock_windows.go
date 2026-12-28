//go:build windows

package main

import (
	"fmt"
	"path/filepath"
	"syscall"
	"time"
)

// An exclusive Windows handle protects the persistent lock file. The OS
// closes the handle when the process exits.
func lockLinuxPublication(dest string) (func() error, error) {
	return lockLinuxPublicationWithWait(dest, nil)
}

func lockLinuxPublicationWithWait(dest string, onBlocked func()) (func() error, error) {
	path := filepath.Join(dest, ".xberg-publish-lock")
	name, err := syscall.UTF16PtrFromString(path)
	if err != nil {
		return nil, fmt.Errorf("encode native publication lock %s: %w", path, err)
	}
	const sharingViolation syscall.Errno = 32 // ERROR_SHARING_VIOLATION
	deadline := time.Now().Add(30 * time.Second)
	for {
		handle, err := syscall.CreateFile(name, syscall.GENERIC_READ|syscall.GENERIC_WRITE, 0,
			nil, syscall.OPEN_ALWAYS, syscall.FILE_ATTRIBUTE_NORMAL, 0)
		if err == nil {
			return func() error { return syscall.CloseHandle(handle) }, nil
		}
		if err != sharingViolation {
			return nil, fmt.Errorf("acquire native publication lock %s: %w", path, err)
		}
		if onBlocked != nil {
			onBlocked()
			onBlocked = nil
		}
		if time.Now().After(deadline) {
			return nil, fmt.Errorf("timed out waiting for native publication lock %s", path)
		}
		time.Sleep(25 * time.Millisecond)
	}
}
