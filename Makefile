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
test:
	./scripts/test-blood unit
test-fast:
	python3 -m unittest discover -s tests -p 'test_*.py'
	./scripts/test-blood unit
test-ui:
	./scripts/agent-ui-blood test
check:
	. scripts/blood-env && cd src && "$$BLOOD" pkg fetch && "$$BLOOD" check && "$$BLOOD" lint
dmg: build
	./scripts/make-dmg dist/omsubsys.app dist/omsubsys.dmg
	./scripts/check-dmg dist/omsubsys.dmg
