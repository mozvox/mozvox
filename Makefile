SLINT_LSP ?= slint-lsp

.PHONY: all build fast run test fmt clean mcp appimage

all: build

build:
	cargo build --release
	@mkdir -p bin
	cp -f target/release/mozvox bin/

# A quicker, bigger build for trying changes: bin/mozvox-fast.
fast:
	cargo build --profile fast
	@mkdir -p bin
	cp -f target/fast/mozvox bin/mozvox-fast

run: build
	bin/mozvox $(ARGS)

test:
	cargo test

# Development build with Slint's MCP server (SLINT_MCP_PORT=9315 bin/mozvox).
mcp:
	SLINT_EMIT_DEBUG_INFO=1 cargo build --features mcp

fmt:
	cargo fmt
	$(SLINT_LSP) format -i ui/*.slint

# dist/mozvox-linux-amd64.AppImage (needs appimagetool).
appimage: build
	packaging/appimage.sh

clean:
	cargo clean
	rm -rf bin dist
