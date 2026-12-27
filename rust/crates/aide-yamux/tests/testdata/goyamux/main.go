// Command goyamux is the hashicorp/yamux end of aide-yamux's interop tests
// (rust/crates/aide-yamux/tests/interop.rs): it dials the Rust session over
// TCP as the relay's peers do, with transport.YamuxConfig's settings, and
// runs one scenario. It exits 0 when the scenario went as it should.
package main

import (
	"bytes"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"math/rand/v2"
	"net"
	"os"
	"sync"
	"time"

	"github.com/hashicorp/yamux"
)

func config() *yamux.Config {
	c := yamux.DefaultConfig()
	c.KeepAliveInterval = 15 * time.Second
	c.ConnectionWriteTimeout = 30 * time.Second
	c.MaxStreamWindowSize = 1 << 20
	c.LogOutput = os.Stderr
	return c
}

func pattern(n int, seed uint64) []byte {
	r := rand.New(rand.NewPCG(seed, seed))
	b := make([]byte, n)
	for i := range b {
		b[i] = byte(r.Uint32())
	}
	return b
}

// echo sends n bytes on a stream the Rust end echoes, closes its side, and
// checks what comes back.
func echo(sess *yamux.Session, n int, seed uint64) error {
	st, err := sess.OpenStream()
	if err != nil {
		return err
	}
	defer st.Close()
	if _, err := st.Write([]byte{'e'}); err != nil {
		return err
	}
	want := pattern(n, seed)
	errc := make(chan error, 1)
	go func() {
		_, err := st.Write(want)
		if err == nil {
			err = st.Close() // FIN: the echo then ends
		}
		errc <- err
	}()
	got, err := io.ReadAll(st)
	if err != nil {
		return fmt.Errorf("read echo: %w", err)
	}
	if err := <-errc; err != nil {
		return fmt.Errorf("write: %w", err)
	}
	if !bytes.Equal(got, want) {
		return fmt.Errorf("echo of %d bytes came back as %d bytes, different", n, len(got))
	}
	return nil
}

func ask(sess *yamux.Session, cmd byte) (string, error) {
	st, err := sess.OpenStream()
	if err != nil {
		return "", err
	}
	defer st.Close()
	if _, err := st.Write([]byte{cmd}); err != nil {
		return "", err
	}
	b, err := io.ReadAll(st)
	return string(b), err
}

func run(sess *yamux.Session, scenario string) error {
	switch scenario {
	case "echo":
		// Past the initial window (256 KiB) and the largest (1 MiB) both ways.
		for i, n := range []int{0, 1, 1000, 256 << 10, 3 << 20} {
			if err := echo(sess, n, uint64(i)); err != nil {
				return err
			}
		}
	case "concurrent":
		var wg sync.WaitGroup
		errs := make(chan error, 100)
		for i := range 100 {
			wg.Add(1)
			go func() {
				defer wg.Done()
				errs <- echo(sess, 64<<10+i, uint64(i))
			}()
		}
		wg.Wait()
		close(errs)
		for err := range errs {
			if err != nil {
				return err
			}
		}
		if n := sess.NumStreams(); n != 0 {
			return fmt.Errorf("%d streams left open", n)
		}
	case "ping":
		for range 3 {
			if _, err := sess.Ping(); err != nil {
				return fmt.Errorf("ping the rust end: %w", err)
			}
		}
		if got, err := ask(sess, 'p'); err != nil || got != "ok" {
			return fmt.Errorf("rust pinged us: %q %v", got, err)
		}
	case "opened":
		// The Rust end opens a stream to this one (the relay a tunnel to a
		// machine), sends 2 MiB and its hash, then reads what comes back.
		errc := make(chan error, 1)
		go func() {
			st, err := sess.AcceptStream()
			if err != nil {
				errc <- err
				return
			}
			defer st.Close()
			b, err := io.ReadAll(st)
			if err != nil {
				errc <- err
				return
			}
			if want := pattern(2<<20, 7); !bytes.Equal(b, want) {
				errc <- fmt.Errorf("opened stream carried %d bytes, different", len(b))
				return
			}
			sum := sha256.Sum256(b)
			_, err = st.Write(sum[:]) // after its FIN: a half close
			errc <- err
		}()
		if got, err := ask(sess, 'o'); err != nil || got != "ok" {
			return fmt.Errorf("rust opened a stream: %q %v", got, err)
		}
		if err := <-errc; err != nil {
			return err
		}
	case "goaway":
		if got, err := ask(sess, 'g'); err != nil || got != "ok" {
			return fmt.Errorf("go away: %q %v", got, err)
		}
		if _, err := sess.OpenStream(); !errors.Is(err, yamux.ErrRemoteGoAway) {
			return fmt.Errorf("opened a stream after go away: %v", err)
		}
	case "close":
		st, err := sess.OpenStream()
		if err != nil {
			return err
		}
		st.Write([]byte{'c'})
		select {
		case <-sess.CloseChan():
		case <-time.After(10 * time.Second):
			return errors.New("the session did not close")
		}
		if _, err := st.Read(make([]byte, 1)); err == nil {
			return errors.New("read a closed session's stream")
		}
	case "reset":
		// A stream the Rust end resets: reads and writes fail.
		st, err := sess.OpenStream()
		if err != nil {
			return err
		}
		st.Write([]byte{'x'})
		if _, err := io.ReadAll(st); !errors.Is(err, yamux.ErrConnectionReset) {
			return fmt.Errorf("read a reset stream: %v", err)
		}
	default:
		return fmt.Errorf("unknown scenario %q", scenario)
	}
	return nil
}

func main() {
	if len(os.Args) != 3 {
		fmt.Fprintln(os.Stderr, "usage: goyamux ADDR SCENARIO")
		os.Exit(2)
	}
	conn, err := net.Dial("tcp", os.Args[1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	sess, err := yamux.Client(conn, config())
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	if err := run(sess, os.Args[2]); err != nil {
		fmt.Fprintln(os.Stderr, os.Args[2]+":", err)
		os.Exit(1)
	}
	sess.Close()
}
