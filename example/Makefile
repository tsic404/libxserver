# Builds the example compositor only.  The library itself is a cargo artifact; this
# Makefile never becomes part of the cargo workspace and only links against
# the already built libxserver.so.

REQUIRED_WLROOTS := 0.20.2
WLROOTS_PC := wlroots-0.20
# Build against the installed package instead of the source tree with
#   make XSV_INCLUDE=/usr/include/libxserver XSV_LIB=/usr/lib
XSV_LIB ?= ../target/debug
XSV_INCLUDE ?= ../include

CC ?= cc
SCANNER ?= wayland-scanner
BUILD := build

SERVER_PKGS := $(WLROOTS_PC) wayland-server xkbcommon pixman-1
CLIENT_PKGS := wayland-client xkbcommon

WARN := -Wall -Wextra -Wno-unused-parameter
SERVER_CFLAGS := $(WARN) -DWLR_USE_UNSTABLE -I$(XSV_INCLUDE) -I$(BUILD) \
	$(shell pkg-config --cflags $(SERVER_PKGS))
SERVER_LIBS := $(shell pkg-config --libs $(SERVER_PKGS)) \
	-L$(XSV_LIB) -lxserver -Wl,-rpath,$(abspath $(XSV_LIB)) -lm -ldl
CLIENT_CFLAGS := $(WARN) -I$(BUILD) $(shell pkg-config --cflags $(CLIENT_PKGS))
CLIENT_LIBS := $(shell pkg-config --libs $(CLIENT_PKGS))

PROTOCOLS := \
	$(BUILD)/xdg-shell-client-protocol.c \
	$(BUILD)/xdg-shell-client-protocol.h \
	$(BUILD)/virtual-keyboard-unstable-v1-client-protocol.c \
	$(BUILD)/virtual-keyboard-unstable-v1-client-protocol.h \
	$(BUILD)/wlr-virtual-pointer-unstable-v1-client-protocol.c \
	$(BUILD)/wlr-virtual-pointer-unstable-v1-client-protocol.h

SERVER_PROTOCOLS := \
	$(BUILD)/xsv-virtual-touch-v1-server-protocol.c \
	$(BUILD)/xsv-virtual-touch-v1-server-protocol.h

all: check-deps xsv-compositor native-app x11-app input-driver ppm-check \
	batch-map-client

check-deps:
	@v=$$(pkg-config --modversion $(WLROOTS_PC) 2>/dev/null || true); \
	if [ "$$v" != "$(REQUIRED_WLROOTS)" ]; then \
		echo "example: need $(WLROOTS_PC) $(REQUIRED_WLROOTS), found '$$v'" >&2; \
		exit 1; \
	fi
	@for p in $(SERVER_PKGS) $(CLIENT_PKGS); do \
		pkg-config --exists $$p || { \
			echo "example: missing pkg-config module $$p" >&2; exit 1; }; \
	done

$(BUILD):
	mkdir -p $(BUILD)

define PROTOCOL_RULES
$(BUILD)/$(1)-client-protocol.c: protocol/$(2).xml | $(BUILD)
	$$(SCANNER) private-code $$< $$@
$(BUILD)/$(1)-client-protocol.h: protocol/$(2).xml | $(BUILD)
	$$(SCANNER) client-header $$< $$@
endef

$(eval $(call PROTOCOL_RULES,xdg-shell,xdg-shell))
$(eval $(call PROTOCOL_RULES,virtual-keyboard-unstable-v1,virtual-keyboard-unstable-v1))
$(eval $(call PROTOCOL_RULES,wlr-virtual-pointer-unstable-v1,wlr-virtual-pointer-unstable-v1))

$(BUILD)/xsv-virtual-touch-v1-server-protocol.c: protocol/xsv-virtual-touch-v1.xml | $(BUILD)
	$(SCANNER) private-code $< $@
$(BUILD)/xsv-virtual-touch-v1-server-protocol.h: protocol/xsv-virtual-touch-v1.xml | $(BUILD)
	$(SCANNER) server-header $< $@
$(BUILD)/xsv-virtual-touch-v1-client-protocol.c: protocol/xsv-virtual-touch-v1.xml | $(BUILD)
	$(SCANNER) private-code $< $@
$(BUILD)/xsv-virtual-touch-v1-client-protocol.h: protocol/xsv-virtual-touch-v1.xml | $(BUILD)
	$(SCANNER) client-header $< $@

xsv-compositor: src/compositor.c src/host-x11.c src/host-x11.h src/host-xwm.c \
		src/host-xwm.h src/host-xsettings.c src/host-xsettings.h \
		src/host-wait.h src/host-display.h src/host-control.h src/host-chrome.h src/host-input.h src/host-input-quantize.h \
		$(SERVER_PROTOCOLS) | $(BUILD)
	$(CC) $(SERVER_CFLAGS) -o $@ src/compositor.c src/host-x11.c src/host-xwm.c \
		src/host-xsettings.c $(BUILD)/xsv-virtual-touch-v1-server-protocol.c \
		$(SERVER_LIBS)

native-app: src/native-app.c $(BUILD)/xdg-shell-client-protocol.c \
		$(BUILD)/xdg-shell-client-protocol.h
	$(CC) $(CLIENT_CFLAGS) -o $@ src/native-app.c \
		$(BUILD)/xdg-shell-client-protocol.c $(CLIENT_LIBS)

input-driver: src/input-driver.c $(BUILD)/virtual-keyboard-unstable-v1-client-protocol.c \
		$(BUILD)/virtual-keyboard-unstable-v1-client-protocol.h \
		$(BUILD)/wlr-virtual-pointer-unstable-v1-client-protocol.c \
		$(BUILD)/wlr-virtual-pointer-unstable-v1-client-protocol.h \
		$(BUILD)/xsv-virtual-touch-v1-client-protocol.c \
		$(BUILD)/xsv-virtual-touch-v1-client-protocol.h
	$(CC) $(CLIENT_CFLAGS) -o $@ src/input-driver.c \
		$(BUILD)/virtual-keyboard-unstable-v1-client-protocol.c \
		$(BUILD)/wlr-virtual-pointer-unstable-v1-client-protocol.c \
		$(BUILD)/xsv-virtual-touch-v1-client-protocol.c $(CLIENT_LIBS)

x11-app: src/x11-app.c
	$(CC) $(WARN) -o $@ src/x11-app.c

ppm-check: src/ppm-check.c
	$(CC) $(WARN) -o $@ src/ppm-check.c

batch-map-client: uat/clients/batch-map-client.c
	$(CC) $(WARN) -o $@ uat/clients/batch-map-client.c

clean:
	rm -rf $(BUILD) xsv-compositor native-app x11-app input-driver ppm-check \
		batch-map-client

.PHONY: all check-deps clean
