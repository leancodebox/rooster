.PHONY: build package-darwin test web

web:
	cd web && pnpm build

build: web
	cargo build --locked --release

package-darwin: web
	./macos/package.sh

test: build
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked
	python3 tests/smoke.py
	python3 -B tests/reliability.py
	cd web && pnpm lint
