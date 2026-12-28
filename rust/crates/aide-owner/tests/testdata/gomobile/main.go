// Command gomobile is Go's phone core (internal/mobile) in a process of its
// own, for aide-owner's world tests to run beside the Rust one
// (aide-mobile-core) and ask both the same: it speaks as
// e2e/mobile_test.go's TestMobileCoreProcess does. It starts the core with
// its data in the directory its argument names and says "core <port>
// <token>" (or "error <err>"); then each line on stdin, pause, resume or
// network, is done and answered "did <line>".
package main

import (
	"bufio"
	"fmt"
	"io"
	"log/slog"
	"os"

	"github.com/samir2015dzh/aide/internal/mobile"
)

func main() {
	c, err := mobile.Start(os.Args[1], slog.New(slog.NewTextHandler(io.Discard, nil)))
	if err != nil {
		fmt.Println("error", err)
		os.Exit(1)
	}
	fmt.Println("core", c.Port(), c.Token())
	sc := bufio.NewScanner(os.Stdin)
	for sc.Scan() {
		switch sc.Text() {
		case "pause":
			c.Pause()
		case "resume":
			c.Resume()
		case "network":
			c.Reconnect()
		}
		fmt.Println("did", sc.Text())
	}
	os.Exit(0)
}
