//go:build !linux && !darwin && !windows

package main

import (
	"fmt"
	"os"
	"path/filepath"
	"time"
)

// Cross-target Linux setup on unsupported hosts uses atomic directory creation.
// A crashed writer can leave the directory behind. Never steal it.
func lockLinuxPublication(dest string) (func() error, error) {
	return lockLinuxPublicationWithWait(dest, nil)
}

func lockLinuxPublicationWithWait(dest string, onBlocked func()) (func() error, error) {
	lock := filepath.Join(dest, ".xberg-publish-lock-dir")
	deadline := time.Now().Add(30 * time.Second)
	for {
		err := os.Mkdir(lock, 0o700)
		if err == nil {
			return func() error { return os.Remove(lock) }, nil
		}
		if !os.IsExist(err) {
			return nil, fmt.Errorf("acquire native publication lock %s: %w", lock, err)
		}
		if onBlocked != nil {
			onBlocked()
			onBlocked = nil
		}
		if time.Now().After(deadline) {
			return nil, fmt.Errorf("timed out waiting for native publication lock %s; remove it only if no setup process is active", lock)
		}
		time.Sleep(25 * time.Millisecond)
	}
}
