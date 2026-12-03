package main

import (
	"errors"
	"os"
)

// redirect is Unix's: no service of Windows writes stderr to the log.
func redirect(*os.File, []*os.File) error { return errors.ErrUnsupported }
