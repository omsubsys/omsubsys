.PHONY: build run dev debug test test-fast test-ui check dmg
.PHONY: build-linux run-linux deb test-deb test-linux test-linux-shared test-linux-ui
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

# The Linux client. `check` above works on Linux too; see docs/linux-testing.md.
# Opening a window needs wgpu-native linked in, so these builds link it.
build-linux:
	OMSUBSYS_LINK_WGPU=1 ./scripts/build-linux
run-linux: build-linux
	dist/linux/omsubsys
deb: build-linux
	./scripts/make-deb dist/linux dist/omsubsys.deb
test-deb: build-linux
	./scripts/test-deb dist/linux
test-linux: test-linux-shared test-linux-ui
test-linux-shared:
	. scripts/blood-env && cd src && "$$BLOOD" pkg fetch && \
		"$$BLOOD" test omcore --all-reaching && \
		"$$BLOOD" test wininput && \
		"$$BLOOD" test vmcontract
# `ui` does not compile on Linux without the BLOOD_CC wrapper scripts/linux-cc.
# linclient has no tests until OMS-67, and `blood test` exits 2 for that; with a
# test file in it, any failure counts.
test-linux-ui:
	. scripts/blood-env && export BLOOD_CC="$${BLOOD_CC:-$$PWD/scripts/linux-cc}" && \
		cd src && "$$BLOOD" pkg fetch && \
		"$$BLOOD" test panels --all-reaching && \
		"$$BLOOD" test linwindow && \
		"$$BLOOD" test lininput && \
		"$$BLOOD" test linviewer && \
		{ "$$BLOOD" test linclient || { status=$$?; \
			[ $$status = 2 ] && ! ls linclient/*_tests.blood >/dev/null 2>&1 && \
			echo 'linclient has no tests yet.'; }; }
