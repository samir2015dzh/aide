package acp

import (
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

// The version of the desktop app an agent's CLI runs from (工单 #225).
// DeepSeek Harness's ACP bridge names a fixed version in initialize's
// agentInfo ({name: "deepseek-harness-acp", version: "0.0.1"},
// @deepseek-ai/dsh-acp 0.2.2-rc.5 src/index.ts), whatever DSH's own is;
// DSH's is its app's: the version in the app's own package.json, as its
// installer records it (0.2.2-rc.5 on a machine where the bridge says
// 0.0.1).

// appVersion is the version of the Electron app whose resources hold
// script: the version its own package.json names, unpacked
// (resources/app) or inside resources/app.asar, as Electron looks for its
// code. "" when script is in no app's resources, or the app names none.
func appVersion(script string) string {
	res := resourcesDir(script)
	if res == "" {
		return ""
	}
	if v := packageVersion(readSmall(filepath.Join(res, "app", "package.json"))); v != "" {
		return v
	}
	return asarVersion(filepath.Join(res, "app.asar"))
}

// resourcesDir is the Electron app's resources folder (Windows'
// resources, a Mac's Contents/Resources) that holds script in its app,
// app.asar or app.asar.unpacked; "" for none.
func resourcesDir(script string) string {
	for dir := filepath.Dir(script); dir != filepath.Dir(dir); dir = filepath.Dir(dir) {
		switch filepath.Base(dir) {
		case "app", "app.asar", "app.asar.unpacked":
			if parent := filepath.Dir(dir); strings.EqualFold(filepath.Base(parent), "resources") {
				return parent
			}
		}
	}
	return ""
}

// packageMax bounds a package.json read: an app's is a few kilobytes.
const packageMax = 1 << 20

// asarHeaderMax bounds an app.asar's header (its file list): a large
// app's is a few megabytes.
const asarHeaderMax = 64 << 20

// releaseRE is a version as a package.json names one (semver).
var releaseRE = regexp.MustCompile(`^\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]*)?$`)

// packageVersion is the version b, a package.json, names; "" when it is
// not one, or names none.
func packageVersion(b []byte) string {
	var pkg struct {
		Version string `json:"version"`
	}
	if b == nil || json.Unmarshal(b, &pkg) != nil {
		return ""
	}
	if v := strings.TrimSpace(pkg.Version); releaseRE.MatchString(v) {
		return v
	}
	return ""
}

func readSmall(path string) []byte {
	f, err := os.Open(path)
	if err != nil {
		return nil
	}
	defer f.Close()
	b, err := io.ReadAll(io.LimitReader(f, packageMax+1))
	if err != nil || len(b) > packageMax {
		return nil
	}
	return b
}

// asarVersions keeps what an archive's package.json said while the archive
// is the same file: its header is read once per app version, not at every
// check.
var asarVersions struct {
	sync.Mutex
	m map[string]asarRead
}

type asarRead struct {
	size    int64
	mod     time.Time
	version string
}

// asarVersion is the version the package.json at the root of an app.asar
// archive names; "" when there is none.
func asarVersion(archive string) string {
	st, err := os.Stat(archive)
	if err != nil || st.IsDir() {
		return ""
	}
	asarVersions.Lock()
	defer asarVersions.Unlock()
	if r, ok := asarVersions.m[archive]; ok && r.size == st.Size() && r.mod.Equal(st.ModTime()) {
		return r.version
	}
	b, err := asarFile(archive, "package.json")
	if err != nil {
		return "" // not kept: the next check reads it again
	}
	v := packageVersion(b)
	if asarVersions.m == nil {
		asarVersions.m = map[string]asarRead{}
	}
	asarVersions.m[archive] = asarRead{size: st.Size(), mod: st.ModTime(), version: v}
	return v
}

// asarFile reads the file name at the root of an asar archive (Electron's
// format: a pickled uint32, the header's size; the header, a pickled JSON
// string listing each file's size and offset; then the files' bytes,
// offsets counted from the header's end). A file kept out of the archive
// ("unpacked") is in the folder beside it, archive + ".unpacked".
func asarFile(archive, name string) ([]byte, error) {
	f, err := os.Open(archive)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return nil, err
	}
	fileSize := st.Size()
	var head [16]byte
	if _, err := io.ReadFull(f, head[:]); err != nil {
		return nil, err
	}
	le := binary.LittleEndian
	headerSize, jsonSize := int64(le.Uint32(head[4:8])), int64(le.Uint32(head[12:16]))
	innerSize := int64(le.Uint32(head[8:12]))
	if le.Uint32(head[0:4]) != 4 || jsonSize > asarHeaderMax || jsonSize+8 > headerSize || innerSize+4 > headerSize || jsonSize+4 > innerSize || 16+jsonSize > fileSize || 8+headerSize > fileSize {
		return nil, errors.New("not an asar archive")
	}
	js := make([]byte, jsonSize)
	if _, err := f.ReadAt(js, 16); err != nil {
		return nil, err
	}
	var header struct {
		Files map[string]struct {
			Size     int64           `json:"size"`
			Offset   string          `json:"offset"`
			Unpacked bool            `json:"unpacked"`
			Files    json.RawMessage `json:"files"`
		} `json:"files"`
	}
	if err := json.Unmarshal(js, &header); err != nil {
		return nil, err
	}
	e, ok := header.Files[name]
	switch {
	case !ok || e.Files != nil:
		return nil, fmt.Errorf("no %s in the archive", name)
	case e.Size < 0 || e.Size > packageMax:
		return nil, fmt.Errorf("%s is %d bytes", name, e.Size)
	case e.Unpacked:
		b := readSmall(filepath.Join(archive+".unpacked", name))
		if b == nil {
			return nil, fmt.Errorf("no %s beside the archive", name)
		}
		return b, nil
	}
	off, err := strconv.ParseInt(e.Offset, 10, 64)
	if err != nil || off < 0 || 8+headerSize+off+e.Size > fileSize {
		return nil, fmt.Errorf("%s's offset %q", name, e.Offset)
	}
	b := make([]byte, e.Size)
	if _, err := f.ReadAt(b, 8+headerSize+off); err != nil {
		return nil, err
	}
	return b, nil
}
