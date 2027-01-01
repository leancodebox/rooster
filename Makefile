.PHONY: build package-darwin test test-browser web

web:
	cd web && pnpm build

build: web
	cargo build --locked --release

package-darwin: web
	./macos/package.sh

test: build
	cargo fmt --check
	cargo check --locked
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked --release
	cd web && pnpm lint

test-browser: web
	cd web && pnpm test
