SHELL := /bin/bash
.DEFAULT_GOAL := build

BUILD_DIR := $(CURDIR)/target
PACKAGE_DIR := $(BUILD_DIR)/package
MAKEPKG_FLAGS ?=
SERVICE := stream-deck-clock.service

.PHONY: build package install start stop restart status logs

build:
	cargo build --release --locked --target-dir "$(BUILD_DIR)"

package: build
	install -d "$(PACKAGE_DIR)"
	install -m755 "$(BUILD_DIR)/release/stream-deck-clock" "$(PACKAGE_DIR)/stream-deck-clock"
	install -m644 packaging/PKGBUILD packaging/$(SERVICE) \
		packaging/70-stream-deck-clock.rules README.md assets/FiraSans-LICENSE.txt "$(PACKAGE_DIR)/"
	cd "$(PACKAGE_DIR)" && PKGDEST="$(PACKAGE_DIR)" makepkg --force --cleanbuild $(MAKEPKG_FLAGS)

install: package
	sudo -A pacman -U "$$(cd "$(PACKAGE_DIR)" && PKGDEST="$(PACKAGE_DIR)" makepkg --packagelist)"
	sudo -A udevadm control --reload-rules
	systemctl --user daemon-reload
	@echo "Reconnect the Stream Deck if access was not already granted, then run: make start"

start:
	systemctl --user enable --now $(SERVICE)

stop:
	systemctl --user disable --now $(SERVICE)

restart:
	systemctl --user restart $(SERVICE)

status:
	systemctl --user --no-pager status $(SERVICE)

logs:
	journalctl --user -u $(SERVICE) -f
