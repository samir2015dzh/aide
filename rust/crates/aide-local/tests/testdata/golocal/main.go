// Command golocal is Go's side of aide-local's tests: Go's
// internal/localipc serving, dialing and failing, as aided, the aide CLI and
// the owner app use it.
//
//	golocal serve PATH     serves PATH over HTTP/1.1, as the machine serves
//	                       its control socket, until stdin closes
//	golocal request PATH METHOD URLPATH BODY
//	                       one request to PATH, as the CLI sends it
//	                       (machine.ControlRequest), and who answered
//	golocal hold PATH      dials PATH and reads until it is closed
//	golocal cases          for each case on stdin, Listen's or Dial's error
package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strings"
	"time"

	"github.com/samir2015dzh/aide/internal/localipc"
)

type process struct {
	PID        int    `json:"pid"`
	Executable string `json:"exe"`
}

func peerOf(c net.Conn) process {
	p, _ := localipc.Peer(c)
	return process{p.PID, p.Executable}
}

type connKey struct{}

func serve(path string) {
	ln, err := localipc.Listen(path)
	if err != nil {
		fmt.Println("error:", err)
		os.Exit(1)
	}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /peer", func(w http.ResponseWriter, r *http.Request) {
		json.NewEncoder(w).Encode(peerOf(r.Context().Value(connKey{}).(net.Conn)))
	})
	mux.HandleFunc("POST /echo", func(w http.ResponseWriter, r *http.Request) {
		io.Copy(w, r.Body)
	})
	srv := &http.Server{Handler: mux, ConnContext: func(ctx context.Context, c net.Conn) context.Context {
		return context.WithValue(ctx, connKey{}, c)
	}}
	go srv.Serve(ln)
	fmt.Println("ready")
	io.Copy(io.Discard, os.Stdin)
	srv.Close() // closes ln, which takes the socket away
}

func request(path, method, urlPath, body string) {
	var peer process
	hc := &http.Client{Transport: &http.Transport{DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
		c, err := localipc.Dial(ctx, path)
		if err == nil {
			peer = peerOf(c)
		}
		return c, err
	}}, Timeout: 30 * time.Second}
	out := map[string]any{}
	req, _ := http.NewRequest(method, "http://machine"+urlPath, bytes.NewReader([]byte(body)))
	res, err := hc.Do(req)
	if err != nil {
		out["err"] = err.Error()
	} else {
		b, _ := io.ReadAll(res.Body)
		res.Body.Close()
		out["status"], out["body"], out["peer"] = res.StatusCode, string(b), peer
	}
	json.NewEncoder(os.Stdout).Encode(out)
}

func hold(path string) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	c, err := localipc.Dial(ctx, path)
	if err != nil {
		fmt.Println("error:", err)
		return
	}
	c.SetReadDeadline(time.Now().Add(5 * time.Second))
	b, err := io.ReadAll(c)
	fmt.Printf("read %q, %v\n", b, err)
}

func cases() {
	sc := bufio.NewScanner(os.Stdin)
	enc := json.NewEncoder(os.Stdout)
	for sc.Scan() {
		var c struct{ Fn, Path string }
		if err := json.Unmarshal(sc.Bytes(), &c); err != nil {
			panic(err)
		}
		out := map[string]any{}
		switch c.Fn {
		case "listen":
			ln, err := localipc.Listen(c.Path)
			if err != nil {
				out["err"] = err.Error()
				break
			}
			st, _ := os.Stat(c.Path)
			dir, _ := os.Stat(c.Path[:strings.LastIndex(c.Path, "/")])
			out["sock"], out["dir"] = fmt.Sprintf("%o", st.Mode().Perm()), fmt.Sprintf("%o", dir.Mode().Perm())
			ln.Close()
			_, err = os.Lstat(c.Path)
			out["goneAfterClose"] = os.IsNotExist(err)
		case "dial":
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			conn, err := localipc.Dial(ctx, c.Path)
			cancel()
			if err != nil {
				out["err"] = err.Error()
			} else {
				conn.Close()
				out["ok"] = true
			}
		}
		enc.Encode(out)
	}
}

func main() {
	switch os.Args[1] {
	case "serve":
		serve(os.Args[2])
	case "request":
		request(os.Args[2], os.Args[3], os.Args[4], os.Args[5])
	case "hold":
		hold(os.Args[2])
	case "cases":
		cases()
	}
}
