.PHONY: generate lint test test-rust test-app e2e e2e-real e2e-chaos build app-windows release clean

generate:
	go tool buf generate
	pnpm install --frozen-lockfile
	go tool buf generate --template buf.gen.ts.yaml
	# What rust/crates/aide-proto generates its code from (工单 #320).
	go tool buf build --exclude-source-info --as-file-descriptor-set -o rust/crates/aide-proto/aide.binpb

# Windows is vetted too, so that nothing Unix-only creeps back (docs/windows.md, W0).
lint:
	go tool buf lint
	go vet ./...
	GOOS=windows go vet ./...
	test -z "$$(gofmt -l cmd internal pkg e2e)"
	# What the READMEs show, nothing over 500 KB: videos go in a release.
	test -z "$$(find docs/assets -type f -size +500k)"

test:
	go test ./cmd/... ./internal/... ./pkg/... -count=1

# The Rust components (rust/, 工单 #320).
test-rust:
	go vet ./rust/crates/*/tests/testdata/*/
	cd rust && cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked

# The desktop app's pure logic and types.
test-app:
	pnpm install --frozen-lockfile
	pnpm -r typecheck
	pnpm --filter @aide/core test
	pnpm --filter @aide/desktop test

# End-to-end with real binaries and scripted agents: all, or RUN=<pattern>
# without SKIP=<pattern>.
E2E = cargo run --manifest-path rust/Cargo.toml -p aide-e2e --
e2e:
	$(E2E) -run '$(RUN)' -skip '$(SKIP)' -timeout 45m

# End-to-end with this machine's real Claude Code and Codex (costs tokens).
e2e-real:
	AIDE_REAL_CLI=1 $(E2E) -v -timeout 30m
	AIDE_REAL_CLI=1 go test ./internal/provider/providertest/ -count=1 -v -timeout 30m

# Real Codex under injected faults: killed processes, relay restart,
# provider outage, missing login, concurrency, agent git rewrites.
e2e-chaos:
	AIDE_CHAOS=1 $(E2E) -run TestChaos -v -timeout 90m

build:
	mkdir -p bin
	go build -o bin/ ./cmd/...

# The Windows app: its files from any system, the .msix on Windows (docs/windows.md §6.1).
app-windows:
	pnpm install --frozen-lockfile
	node apps/desktop/scripts/package-win.mjs

release:
	./scripts/release.sh

clean:
	rm -rf bin dist apps/desktop/out
