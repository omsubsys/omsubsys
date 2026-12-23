.PHONY: build run dev debug test test-fast test-ui check dmg
build:
	./scripts/build-macos
run: build
	open dist/omsubsys.app
dev:
	./scripts/dev-macos
debug:
	cargo build --locked --bin omsubsys
	rust-lldb target/debug/omsubsys
test:
	cargo test --workspace --locked
test-fast:
	cargo test --workspace --locked --offline --lib --bins
	python3 -m unittest discover -s tests -p 'test_*.py'
test-ui:
	./scripts/agent-ui test
# Keep in sync with .github/workflows/windows.yml, which runs the same
# workspace-wide fmt and all-targets clippy checks against the Windows targets.
check:
	cargo fmt --all -- --check
	cargo clippy --workspace --locked --all-targets -- -D warnings
dmg: build
	hdiutil create -volname omsubsys -srcfolder dist/omsubsys.app -ov -format UDZO dist/omsubsys.dmg
