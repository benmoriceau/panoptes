export PATH := $(HOME)/.cargo/bin:$(PATH)

CARGO ?= $(shell command -v cargo 2>/dev/null || echo "$(HOME)/.cargo/bin/cargo")
CARGO_FLAGS ?=
ARGS ?=
# Toolchain used for rustfmt / clippy / coverage. Uses +stable when rustup has a stable
# toolchain installed, otherwise falls back to the default cargo on PATH (e.g. Homebrew/distro).
TOOLCHAIN ?= $(shell command -v rustup >/dev/null 2>&1 && rustup toolchain list 2>/dev/null | grep -q '^stable' && echo '+stable')

ifeq ($(RELEASE),1)
CARGO_FLAGS += --release
endif

CRATE_PROTOCOL := panoptes-dash-protocol
CRATE_CORE := panoptes-dash-core
CRATE_PROVIDERS := panoptes-dash-providers
CRATE_CLI := panoptes-dash

.DEFAULT_GOAL := help

.PHONY: help \
	build build.protocol build.core build.providers build.cli build.app release install \
	test test.protocol test.core test.providers test.cli test.app \
	check check.protocol check.core check.providers check.cli \
	fmt fmt.check lint doc coverage deny ci \
	run start run.list run.show run.send run.start clean

help:
	@echo "panoptes Makefile targets:"
	@echo ""
	@echo "  Build & Install:"
	@echo "    make build              Build all crates, binaries, and examples"
	@echo "    make build.protocol     Build $(CRATE_PROTOCOL) and examples"
	@echo "    make build.core         Build $(CRATE_CORE)"
	@echo "    make build.providers    Build $(CRATE_PROVIDERS)"
	@echo "    make build.cli          Build $(CRATE_CLI) binary (alias: build.app)"
	@echo "    make release            Build all crates in release mode"
	@echo "    make install            Install the panoptes binary into ~/.cargo/bin"
	@echo ""
	@echo "  Test:"
	@echo "    make test               Run all unit & integration tests across the workspace"
	@echo "    make test.protocol      Run tests for $(CRATE_PROTOCOL)"
	@echo "    make test.core          Run tests for $(CRATE_CORE)"
	@echo "    make test.providers     Run tests for $(CRATE_PROVIDERS)"
	@echo "    make test.cli           Run tests for $(CRATE_CLI) (alias: test.app)"
	@echo ""
	@echo "  Run:"
	@echo "    make run                Start the live TUI dashboard (alias: start)"
	@echo "    make run.list           Print current sessions once and exit"
	@echo "    make run.show ARGS=...  Print full conversation for a session ID"
	@echo "    make run.send ARGS=...  Send a message/instruction to a live session"
	@echo "    make run.start ARGS=... Start a new session for a provider"
	@echo ""
	@echo "  Check & Clean:"
	@echo "    make check              Type-check the entire workspace"
	@echo "    make check.<module>     Type-check protocol | core | providers | cli"
	@echo "    make fmt                Format the workspace with rustfmt"
	@echo "    make fmt.check          Fail if any file is not rustfmt-formatted"
	@echo "    make lint               Run clippy on all targets, warnings as errors"
	@echo "    make doc                Build API docs, warnings as errors"
	@echo "    make coverage           Line coverage summary (needs cargo-llvm-cov)"
	@echo "    make deny               Audit the dependencies: advisories, licenses (needs cargo-deny)"
	@echo "    make ci                 fmt.check + lint + test + doc (what CI runs)"
	@echo "    make clean              Remove Cargo build artifacts"
	@echo ""
	@echo "  Options: RELEASE=1, CARGO_FLAGS=..., ARGS=..."
	@echo "    TOOLCHAIN=+stable       Toolchain for fmt, fmt.check, lint, doc, coverage (auto-detects"
	@echo "                            rustup +stable; override with TOOLCHAIN= for the default toolchain)"
	@echo ""
	@echo "  Logs: PANOPTES_LOG=debug (or RUST_LOG) sets the level. Subcommands log to stderr;"
	@echo "    the TUI appends to panoptes.log in ~/Library/Caches/panoptes (macOS) or"
	@echo "    ~/.local/state/panoptes (Linux), or to ARGS=\"--log-file <path>\"."

build:
	$(CARGO) build --workspace --bins --examples $(CARGO_FLAGS)

build.protocol:
	$(CARGO) build -p $(CRATE_PROTOCOL) --examples $(CARGO_FLAGS)

build.core:
	$(CARGO) build -p $(CRATE_CORE) $(CARGO_FLAGS)

build.providers:
	$(CARGO) build -p $(CRATE_PROVIDERS) $(CARGO_FLAGS)

build.cli:
	$(CARGO) build -p $(CRATE_CLI) $(CARGO_FLAGS)

build.app: build.cli

release:
	$(CARGO) build --release --workspace --bins --examples $(CARGO_FLAGS)

install:
	$(CARGO) install --locked --path crates/$(CRATE_CLI) $(CARGO_FLAGS)

test:
	$(CARGO) test --workspace $(CARGO_FLAGS)

test.protocol:
	$(CARGO) test -p $(CRATE_PROTOCOL) $(CARGO_FLAGS)

test.core:
	$(CARGO) test -p $(CRATE_CORE) $(CARGO_FLAGS)

test.providers:
	$(CARGO) test -p $(CRATE_PROVIDERS) $(CARGO_FLAGS)

test.cli:
	$(CARGO) test -p $(CRATE_CLI) $(CARGO_FLAGS)

test.app: test.cli

check:
	$(CARGO) check --workspace --bins --examples $(CARGO_FLAGS)

check.protocol:
	$(CARGO) check -p $(CRATE_PROTOCOL) --examples $(CARGO_FLAGS)

check.core:
	$(CARGO) check -p $(CRATE_CORE) $(CARGO_FLAGS)

check.providers:
	$(CARGO) check -p $(CRATE_PROVIDERS) $(CARGO_FLAGS)

check.cli:
	$(CARGO) check -p $(CRATE_CLI) $(CARGO_FLAGS)

fmt:
	$(CARGO) $(TOOLCHAIN) fmt --all

fmt.check:
	$(CARGO) $(TOOLCHAIN) fmt --all -- --check

lint:
	$(CARGO) $(TOOLCHAIN) clippy --workspace --all-targets $(CARGO_FLAGS) -- -D warnings

doc:
	RUSTDOCFLAGS="-D warnings" $(CARGO) $(TOOLCHAIN) doc --workspace --no-deps $(CARGO_FLAGS)

coverage:
	$(CARGO) $(TOOLCHAIN) llvm-cov --workspace --summary-only $(CARGO_FLAGS)

# Not part of `ci`, as it needs a tool that may be missing and downloads the advisories.
deny:
	@command -v cargo-deny >/dev/null 2>&1 || { \
		echo "make deny needs cargo-deny. Install it with: cargo install --locked cargo-deny" >&2; \
		exit 1; \
	}
	$(CARGO) deny --locked check

ci: fmt.check lint test doc

run:
	$(CARGO) run -p $(CRATE_CLI) $(CARGO_FLAGS) -- $(ARGS)

start: run

run.list:
	$(CARGO) run -p $(CRATE_CLI) $(CARGO_FLAGS) -- list $(ARGS)

run.show:
	$(CARGO) run -p $(CRATE_CLI) $(CARGO_FLAGS) -- show $(ARGS)

run.send:
	$(CARGO) run -p $(CRATE_CLI) $(CARGO_FLAGS) -- send $(ARGS)

run.start:
	$(CARGO) run -p $(CRATE_CLI) $(CARGO_FLAGS) -- start $(ARGS)

clean:
	$(CARGO) clean
