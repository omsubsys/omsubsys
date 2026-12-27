.PHONY: build run dev debug test test-fast test-ui check dmg
build:
	./scripts/build-macos
run: build
	open dist/omsubsys.app
dev:
	./scripts/dev-macos
# A development build keeps its own target file and HOME; see scripts/dev-blood.
debug:
	./scripts/build-blood
	mkdir -p dist/dev-home
	OMSUBSYS_CONFIG="$${OMSUBSYS_CONFIG:-$$PWD/omarchy-launchpad.local}" HOME="$$PWD/dist/dev-home" \
		lldb dist/omsubsys-blood.app/Contents/MacOS/omsubsys-blood
# cargo covers the crates the Windows app is built from.
test:
	cargo test --workspace --locked
	./scripts/test-blood unit
test-fast:
	cargo test --workspace --locked --offline --lib --bins
	python3 -m unittest discover -s tests -p 'test_*.py'
	./scripts/test-blood unit
test-ui:
	./scripts/agent-ui-blood test
# Keep in sync with .github/workflows/windows.yml, which runs the same
# workspace-wide fmt and all-targets clippy checks against the Windows targets.
check:
	cargo fmt --all -- --check
	cargo clippy --workspace --locked --all-targets -- -D warnings
	. scripts/blood-env && cd blood && "$$BLOOD" pkg fetch && "$$BLOOD" check && "$$BLOOD" lint
dmg: build
	hdiutil create -volname omsubsys -srcfolder dist/omsubsys.app -ov -format UDZO dist/omsubsys.dmg
