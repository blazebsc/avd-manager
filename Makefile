PREFIX ?= $(HOME)/.local
DESTDIR ?=
CARGO ?= cargo

BIN_DIR = $(DESTDIR)$(PREFIX)/bin
APP_DIR = $(DESTDIR)$(PREFIX)/share/applications
ICON_DIR = $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps
ICON = io.github.blazebsc.AvdManager.svg
DESKTOP = io.github.blazebsc.AvdManager.desktop

.PHONY: build test fmt clippy install uninstall run screenshots clean

build:
	$(CARGO) build --release --workspace

test:
	$(CARGO) test --workspace

fmt:
	$(CARGO) fmt --all

clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

run:
	$(CARGO) run -p avd-manager

install: build
	install -Dm755 target/release/avd-manager $(BIN_DIR)/avd-manager
	install -Dm755 target/release/avd-mcp $(BIN_DIR)/avd-mcp
	install -Dm644 data/$(DESKTOP) $(APP_DIR)/$(DESKTOP)
	install -Dm644 data/$(ICON) $(ICON_DIR)/$(ICON)
	@echo "Installed under $(DESTDIR)$(PREFIX). Run avd-manager, or avd-mcp skill install for agents."

uninstall:
	rm -f $(BIN_DIR)/avd-manager $(BIN_DIR)/avd-mcp $(APP_DIR)/$(DESKTOP) $(ICON_DIR)/$(ICON)

screenshots:
	$(CARGO) run -q -p avd-manager -- --scene overview --snap docs/overview.png --size 940x680 --scale 1 --theme dark
	$(CARGO) run -q -p avd-manager -- --scene control --snap docs/control.png --size 940x680 --scale 1 --theme dark
	$(CARGO) run -q -p avd-manager -- --scene extended-controls --snap docs/extended-controls.png --size 940x680 --scale 1 --theme dark
	$(CARGO) run -q -p avd-manager -- --scene create --snap docs/create.png --size 940x680 --scale 1 --theme dark
	$(CARGO) run -q -p avd-manager -- --scene packages --snap docs/packages.png --size 940x680 --scale 1 --theme dark
	$(CARGO) run -q -p avd-manager -- --scene setup --snap docs/setup.png --size 940x680 --scale 1 --theme dark
	$(CARGO) run -q -p avd-manager -- --scene pair --snap docs/pair.png --size 940x680 --scale 1 --theme dark

clean:
	$(CARGO) clean
