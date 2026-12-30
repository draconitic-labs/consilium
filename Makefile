.PHONY: build test run install

build:
	cargo build --locked --release --workspace

test:
	cargo test --locked --workspace

run:
	cargo run --locked --release -p consilium-app

# For the current user, from this checkout.
install: build
	install -Dm755 target/release/consilium $(HOME)/.local/bin/consilium
	install -Dm755 target/release/grok-chat $(HOME)/.local/bin/grok-chat
	install -Dm644 desktop/icons/cluster/png/consilium-256.png $(HOME)/.local/share/icons/hicolor/256x256/apps/com.flintglade.consilium.png
	install -Dm644 packaging/linux/com.flintglade.consilium.desktop $(HOME)/.local/share/applications/com.flintglade.consilium.desktop
