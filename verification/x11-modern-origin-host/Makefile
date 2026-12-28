# Builds against the installed xserver-abi package only.
CC ?= cc
PKG_CONFIG ?= pkg-config
CFLAGS ?= -O2 -std=c11 -D_GNU_SOURCE -Wall -Wextra -Werror
FIXTURE_REVISION := $(shell git rev-parse HEAD 2>/dev/null || printf unknown)
FIXTURE_DIRTY := $(shell git status --porcelain -- . 2>/dev/null | head -n 1)
ifneq ($(FIXTURE_DIRTY),)
FIXTURE_REVISION := $(FIXTURE_REVISION)-dirty
endif
CPPFLAGS ?= -I/usr/include/libxserver
CPPFLAGS += -DORIGIN_HOST_FIXTURE_REVISION=\"$(FIXTURE_REVISION)\"
CPPFLAGS += -I$(dir $(abspath $(lastword $(MAKEFILE_LIST))))/../x11-modern-gpu-host
DRM_CFLAGS := $(shell $(PKG_CONFIG) --cflags libdrm)
DRM_LIBS := $(shell $(PKG_CONFIG) --libs libdrm)
LDLIBS ?= -L/usr/lib -lxserver
LDLIBS += $(DRM_LIBS)
LDLIBS += -ldl

SOURCES = origin-host.c evidence.c identity.c origin-kms.c ../x11-modern-gpu-host/kms.c
HEADERS = origin-host.h evidence.h identity.h origin-kms.h

# The editor is a real GTK3 X11 application: it only needs the GTK3 headers and
# libraries, never libxserver or wlroots/Seatloom.
GTK_CFLAGS := $(shell $(PKG_CONFIG) --cflags gtk+-3.0)
GTK_LIBS := $(shell $(PKG_CONFIG) --libs gtk+-3.0)
EDITOR_SOURCES = editor.c
EDITOR_HEADERS =

all: origin-host editor

origin-host: $(SOURCES) $(HEADERS)
	$(CC) $(CFLAGS) $(CPPFLAGS) $(DRM_CFLAGS) -o $@ $(SOURCES) $(LDLIBS)

editor: $(EDITOR_SOURCES) $(EDITOR_HEADERS)
	$(CC) $(CFLAGS) $(GTK_CFLAGS) -o $@ $(EDITOR_SOURCES) $(GTK_LIBS)

check: origin-host
	./origin-host --self-test-negatives

clean:
	rm -f origin-host editor

.PHONY: all check clean
