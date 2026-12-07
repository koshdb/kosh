.PHONY: test check run build-release bundle-macos-native bundle-macos-universal bundle-appimage

test:
	cargo test --workspace

check:
	cargo check --workspace --tests --examples

run:
	cargo run -p kosh-app

build-release:
	cargo build --release -p kosh-app

bundle-macos-native:
	./packaging/macos/build_universal_dmg.sh native

bundle-macos-universal:
	./packaging/macos/build_universal_dmg.sh universal

bundle-appimage:
	./packaging/linux/appimage/build_appimage.sh
