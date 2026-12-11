.PHONY: test check run build-release bundle-macos-native bundle-macos-universal bundle-appimage

test:
	cargo test --workspace

check:
	cargo check --workspace --tests --examples

run:
	cargo run -p desktop-application

build-release:
	cargo build --release -p desktop-application

bundle-macos-native:
	./packaging/macos/build_universal_dmg.sh native

bundle-macos-universal:
	./packaging/macos/build_universal_dmg.sh universal

bundle-appimage:
	./packaging/linux/appimage/build_appimage.sh
