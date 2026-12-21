SLINT_LSP ?= slint-lsp

.PHONY: all build run test fmt clean mcp appimage

all: build

build:
	cargo build --release
	@mkdir -p bin
	cp -f target/release/mozvox bin/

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
