//go:build unix

package main

import (
	"os"

	"golang.org/x/sys/unix"
)

// redirect makes each of std write to f.
func redirect(f *os.File, std []*os.File) error {
	for _, s := range std {
		if err := unix.Dup2(int(f.Fd()), int(s.Fd())); err != nil {
			return err
		}
	}
	return nil
}
