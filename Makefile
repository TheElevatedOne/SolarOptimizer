# Needs Rust with the x86_64-pc-windows-gnu target and mingw-w64 gcc. With TOOLCHAIN set to a directory that
# holds its own rustup/, cargo/ and mingw/ (the author keeps one for all game mods), that one is used instead.
TOOLCHAIN    ?= $(HOME)/workdir/modding/elden/ERBetterLod/.toolchain
ifneq ($(wildcard $(TOOLCHAIN)/cargo/bin/cargo),)
export RUSTUP_HOME := $(TOOLCHAIN)/rustup
export CARGO_HOME  := $(TOOLCHAIN)/cargo
export PATH  := $(TOOLCHAIN)/mingw/usr/bin:$(PATH)
CARGO        := $(CARGO_HOME)/bin/cargo
else
CARGO        := cargo
endif

# This machine's paths don't belong in files that other people download.
export RUSTFLAGS := --remap-path-prefix=$(HOME)=~

DLL          := target/x86_64-pc-windows-gnu/release/SolarOptimizer.dll
GAME_DIR     ?= $(HOME)/.local/share/Steam/steamapps/common/Solar Ash
BIN_DIR      := $(GAME_DIR)/Solar/Binaries/Win64
HOST         := $(shell rustc -vV 2>/dev/null | sed -n 's/^host: //p')

.PHONY: all build installer test install uninstall dist clean

all: build

build:
	$(CARGO) build --release

# What other people download from the repository: the mod, and the Windows installer with the mod inside. The Linux
# installer is install.sh, which takes the mod from there. Commit download/ after this.
installer: build
	$(CARGO) build --release -p solaroptimizer-installer
	mkdir -p download
	cp $(DLL) download/dxgi.dll
	cp $(dir $(DLL))SolarOptimizer-Install.exe $(dir $(DLL))SolarOptimizer-Uninstall.exe download/

# The config tests run on this machine; the DLL itself only runs in the game.
test:
	$(CARGO) test --target $(HOST)

# The game loads the mod as dxgi.dll. What is in its way is moved to $(OLD_DIR), never deleted: another mod's
# dxgi.dll, this mod's own xinput1_3.dll from before it was a dxgi.dll, and a config from before the 0.1.0
# restart ([[Toggle]] sections), whose keys no longer exist. A config that is still the default of an earlier commit
# is replaced with today's default; one that was changed is kept as it is.
OLD_DIR      ?= $(BIN_DIR)/SolarOptimizer-old
SET_ASIDE    := set_aside() { mkdir -p "$(OLD_DIR)" && mv --backup=numbered "$$1" "$(OLD_DIR)/" && echo "moved $$1 to $(OLD_DIR)"; }

install: build
	@$(SET_ASIDE); cd "$(BIN_DIR)" && \
	if [ -f dxgi.dll ] && ! grep -q SolarOptimizer dxgi.dll; then set_aside dxgi.dll; fi; \
	for f in xinput1_3.dll xinput1_3.dll.off; do if grep -qs SolarOptimizer $$f; then set_aside $$f; fi; done; \
	if grep -qs '^\[\[Toggle\]\]' SolarOptimizer.toml; then set_aside SolarOptimizer.toml; fi
	cp $(DLL) "$(BIN_DIR)/dxgi.dll"
	@installed="$(BIN_DIR)/SolarOptimizer.toml"; replace() { cp SolarOptimizer.toml "$$installed" && echo "settings: today's defaults"; }; \
	if [ ! -f "$$installed" ]; then replace; \
	elif cmp -s SolarOptimizer.toml "$$installed"; then echo "settings: up to date"; \
	else for c in $$(git log --format=%h -- SolarOptimizer.toml); do \
	  if git show $$c:SolarOptimizer.toml | cmp -s - "$$installed"; then replace; exit; fi; done; \
	  echo "settings: yours are kept; compare them with SolarOptimizer.toml for new keys"; fi

uninstall:
	@if grep -qs SolarOptimizer "$(BIN_DIR)/dxgi.dll"; then rm -f "$(BIN_DIR)/dxgi.dll"; fi
	rm -f "$(BIN_DIR)/SolarOptimizer.toml" "$(BIN_DIR)/SolarOptimizer.log"

dist: build
	rm -rf dist && mkdir -p dist/SolarOptimizer
	cp $(DLL) dist/SolarOptimizer/dxgi.dll
	cp SolarOptimizer.toml README.md CHANGELOG.md dist/SolarOptimizer/
	cd dist && zip -qr SolarOptimizer-$$(grep -m1 '^version' ../Cargo.toml | cut -d'"' -f2).zip SolarOptimizer

clean:
	rm -rf target dist
