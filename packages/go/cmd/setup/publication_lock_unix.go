//go:build linux || darwin

package main

import (
	"fmt"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

// Keep the lock inode in place so every writer locks the same file. The kernel
// releases the lock when the descriptor closes, including on process exit.
func lockLinuxPublication(dest string) (func() error, error) {
	return lockLinuxPublicationWithWait(dest, nil)
}

func lockLinuxPublicationWithWait(dest string, onBlocked func()) (func() error, error) {
	path := filepath.Join(dest, ".xberg-publish-lock")
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, fmt.Errorf("open native publication lock %s: %w", path, err)
	}
	deadline := time.Now().Add(30 * time.Second)
	for {
		err = syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
		if err == nil {
			return file.Close, nil
		}
		if err != syscall.EWOULDBLOCK && err != syscall.EAGAIN && err != syscall.EINTR {
			file.Close()
			return nil, fmt.Errorf("acquire native publication lock %s: %w", path, err)
		}
		if err != syscall.EINTR && onBlocked != nil {
			onBlocked()
			onBlocked = nil
		}
		if time.Now().After(deadline) {
			file.Close()
			return nil, fmt.Errorf("timed out waiting for native publication lock %s", path)
		}
		time.Sleep(25 * time.Millisecond)
	}
}
