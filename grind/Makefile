PACKAGE := grind
BINARY := grind
include ../scripts/rust.mk

ROOT_DIR := $(abspath ..)
DIST_DIR ?= $(ROOT_DIR)/mnt
MACOS_SDK_DIR ?= $(ROOT_DIR)/macos-minimal-sdk
MACOS_AMD64_SDKROOT ?= $(MACOS_SDK_DIR)/sysroot-macos-x86_64
MACOS_ARM64_SDKROOT ?= $(MACOS_SDK_DIR)/sysroot-macos-arm64
MACOSX_DEPLOYMENT_TARGET ?= 11.0

# Cross builds retain Cargo's cache; publish only changed executable bytes.
.PHONY: grind-dist grind-linux-amd64 grind-linux-arm64 grind-macos-amd64 grind-macos-arm64
grind-dist: static-dist grind-linux-amd64 grind-linux-arm64 grind-macos-amd64 grind-macos-arm64

# The download page and updater are source assets published with native clients.
static-dist:
	sh ../scripts/publish-client.sh index.html '$(DIST_DIR)/grind/index.html' brotli
	sh ../scripts/publish-client.sh update-grind '$(DIST_DIR)/grind/update-grind' brotli
	sh ../scripts/publish-client.sh update-risclet '$(DIST_DIR)/grind/update-risclet' brotli

grind-linux-amd64 grind-linux-arm64 grind-macos-amd64 grind-macos-arm64: static-dist

grind-linux-amd64:
	cargo zigbuild --release --locked -p grind --target x86_64-unknown-linux-musl
	sh ../scripts/publish-client.sh ../target/x86_64-unknown-linux-musl/release/grind '$(DIST_DIR)/grind/grind.linux_amd64' static brotli

grind-linux-arm64:
	cargo zigbuild --release --locked -p grind --target aarch64-unknown-linux-musl
	sh ../scripts/publish-client.sh ../target/aarch64-unknown-linux-musl/release/grind '$(DIST_DIR)/grind/grind.linux_arm64' static brotli

grind-macos-amd64:
	$(MAKE) -C $(MACOS_SDK_DIR) sysroot-macos-x86_64
	mkdir -p '$(MACOS_AMD64_SDKROOT)/System/Library/Frameworks'
	SDKROOT='$(MACOS_AMD64_SDKROOT)' MACOSX_DEPLOYMENT_TARGET='$(MACOSX_DEPLOYMENT_TARGET)' RUSTFLAGS='$(RUSTFLAGS) -C link-arg=-Wl,-dead_strip_dylibs' cargo zigbuild --release --locked -p grind --target x86_64-apple-darwin
	sh ../scripts/publish-client.sh ../target/x86_64-apple-darwin/release/grind '$(DIST_DIR)/grind/grind.darwin_amd64' brotli

grind-macos-arm64:
	$(MAKE) -C $(MACOS_SDK_DIR) sysroot-macos-arm64
	mkdir -p '$(MACOS_ARM64_SDKROOT)/System/Library/Frameworks'
	SDKROOT='$(MACOS_ARM64_SDKROOT)' MACOSX_DEPLOYMENT_TARGET='$(MACOSX_DEPLOYMENT_TARGET)' RUSTFLAGS='$(RUSTFLAGS) -C link-arg=-Wl,-dead_strip_dylibs' cargo zigbuild --release --locked -p grind --target aarch64-apple-darwin
	sh ../scripts/publish-client.sh ../target/aarch64-apple-darwin/release/grind '$(DIST_DIR)/grind/grind.darwin_arm64' brotli

mostlyclean: mostlyclean-dist
.PHONY: mostlyclean-dist clean-dist
mostlyclean-dist:
	rm -f '$(DIST_DIR)/grind/'*.br.part
	rm -f '$(DIST_DIR)/grind/grind.linux_amd64.part' '$(DIST_DIR)/grind/grind.linux_arm64.part' '$(DIST_DIR)/grind/grind.darwin_amd64.part' '$(DIST_DIR)/grind/grind.darwin_arm64.part'
	rm -f '$(DIST_DIR)/grind/index.html.part' '$(DIST_DIR)/grind/update-grind.part'
	rm -f '$(DIST_DIR)/grind/index.html.part' '$(DIST_DIR)/grind/update-risclet.part'

clean: clean-dist
clean-dist: mostlyclean-dist
	rm -f '$(DIST_DIR)/grind/grind.linux_amd64' '$(DIST_DIR)/grind/grind.linux_arm64' '$(DIST_DIR)/grind/grind.darwin_amd64' '$(DIST_DIR)/grind/grind.darwin_arm64'
	rm -f '$(DIST_DIR)/grind/grind.linux_amd64.br' '$(DIST_DIR)/grind/grind.linux_arm64.br' '$(DIST_DIR)/grind/grind.darwin_amd64.br' '$(DIST_DIR)/grind/grind.darwin_arm64.br'
	rm -f '$(DIST_DIR)/grind/index.html' '$(DIST_DIR)/grind/update-grind'
	rm -f '$(DIST_DIR)/grind/index.html' '$(DIST_DIR)/grind/update-risclet'
	rm -f '$(DIST_DIR)/grind/index.html.br' '$(DIST_DIR)/grind/update-grind.br'
	rm -f '$(DIST_DIR)/grind/index.html.br' '$(DIST_DIR)/grind/update-risclet.br'

.PHONY: static-dist
