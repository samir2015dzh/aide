package machine

import (
	"context"
	"regexp"
	"strconv"
	"strings"
)

// bigBinary is how big a binary file may be, before or after, for its
// diff to carry the file itself (git diff --binary); a bigger one gets git's
// one line "Binary files … differ" instead, and the diff's stat still counts
// it (工单 #297 #3). A changed 200 MiB model weighs 270 MiB of base85 in the
// diff, page after page that no viewer shows.
const bigBinary = 1 << 20

// maxBigBinaryArgs bounds the pathspecs the big binaries add to a git
// command line (Windows takes 32 KiB); past it, no binary file's bytes are
// in the diff.
const maxBigBinaryArgs = 16 << 10

var statBinRE = regexp.MustCompile(`\| *Bin (\d+) -> (\d+) bytes$`)

// diffCommands are the git commands whose output, one after the other, is
// the diff from..to: git diff --binary, but with each binary file bigger than
// bigBinary left out of it and shown at the end, without its bytes.
func diffCommands(ctx context.Context, dir, from, to string) ([][]string, error) {
	whole := [][]string{{"diff", "--binary", from, to}}
	big, err := bigBinaries(ctx, dir, from, to)
	if err != nil || len(big) == 0 {
		return whole, err
	}
	n := 0
	for _, p := range big {
		n += len(p) + len(":(exclude,top,literal)") + 1
	}
	if n > maxBigBinaryArgs {
		return [][]string{{"diff", from, to}}, nil
	}
	rest := []string{"diff", "--binary", from, to, "--", ":(top)"}
	only := []string{"diff", from, to, "--"}
	for _, p := range big {
		rest = append(rest, ":(exclude,top,literal)"+p)
		only = append(only, ":(top,literal)"+p)
	}
	return [][]string{rest, only}, nil
}

// bigBinaries are the paths, from the top of the repository, of the binary
// files that from..to changes and that are bigger than bigBinary on either
// side. git diff --numstat names the binary files exactly (its "-" counts),
// and --stat, which lists the same files in the same order, gives their
// sizes.
func bigBinaries(ctx context.Context, dir, from, to string) ([]string, error) {
	num, err := git(ctx, dir, "diff", "--no-renames", "--numstat", "-z", from, to)
	if err != nil {
		return nil, err
	}
	var paths []string
	var binary []bool
	any := false
	for rec := range strings.SplitSeq(strings.TrimSuffix(num, "\x00"), "\x00") {
		if rec == "" {
			continue
		}
		f := strings.SplitN(rec, "\t", 3)
		if len(f) != 3 {
			continue
		}
		b := f[0] == "-" && f[1] == "-"
		any = any || b
		paths, binary = append(paths, f[2]), append(binary, b)
	}
	if !any {
		return nil, nil
	}
	st, err := git(ctx, dir, "diff", "--no-renames", "--stat=100000,100000", "--stat-count=1000000", from, to)
	if err != nil {
		return nil, err
	}
	lines := strings.Split(st, "\n")
	var big []string
	for i, p := range paths {
		if !binary[i] || i >= len(lines) {
			continue
		}
		m := statBinRE.FindStringSubmatch(strings.TrimRight(lines[i], " "))
		if m == nil {
			continue
		}
		a, _ := strconv.ParseInt(m[1], 10, 64)
		b, _ := strconv.ParseInt(m[2], 10, 64)
		if max(a, b) > bigBinary {
			big = append(big, p)
		}
	}
	return big, nil
}
