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

DLL          := target/x86_64-pc-windows-gnu/release/SolarOptimizer.dll
GAME_DIR     ?= $(HOME)/.local/share/Steam/steamapps/common/Solar Ash
BIN_DIR      := $(GAME_DIR)/Solar/Binaries/Win64
HOST         := $(shell rustc -vV 2>/dev/null | sed -n 's/^host: //p')

.PHONY: all build test install uninstall dist clean

all: build

build:
	$(CARGO) build --release

# The config tests run on this machine; the DLL itself only runs in the game.
test:
	$(CARGO) test --target $(HOST)

# The game loads the mod as xinput1_3.dll. A config you edited is kept; one from before the 0.1.0 restart
# (it has a [Bench] section) is moved aside, because its keys no longer exist.
install: build
	@if grep -qs '^\[Bench\]' "$(BIN_DIR)/SolarOptimizer.toml"; then \
		mv "$(BIN_DIR)/SolarOptimizer.toml" "$(BIN_DIR)/SolarOptimizer.toml.old"; \
		echo "old config kept as SolarOptimizer.toml.old"; fi
	cp $(DLL) "$(BIN_DIR)/xinput1_3.dll"
	cp -n SolarOptimizer.toml "$(BIN_DIR)/" || true

uninstall:
	rm -f "$(BIN_DIR)/xinput1_3.dll" "$(BIN_DIR)/SolarOptimizer.toml" "$(BIN_DIR)/SolarOptimizer.log"

dist: build
	rm -rf dist && mkdir -p dist/SolarOptimizer
	cp $(DLL) dist/SolarOptimizer/xinput1_3.dll
	cp SolarOptimizer.toml README.md CHANGELOG.md dist/SolarOptimizer/
	cd dist && zip -qr SolarOptimizer-$$(grep -m1 '^version' ../Cargo.toml | cut -d'"' -f2).zip SolarOptimizer

clean:
	rm -rf target dist
