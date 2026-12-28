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
CPPFLAGS += -DX07_HOST_FIXTURE_REVISION=\"$(FIXTURE_REVISION)\"
LDLIBS ?= -L/usr/lib -lxserver

SOURCES = x07-host.c evidence.c identity.c
HEADERS = x07-host.h evidence.h identity.h

# The editor is a real GTK3 X11 application: it only needs the GTK3 headers and
# libraries, never libxserver or wlroots/Seatloom.
GTK_CFLAGS := $(shell $(PKG_CONFIG) --cflags gtk+-3.0)
GTK_LIBS := $(shell $(PKG_CONFIG) --libs gtk+-3.0)
EDITOR_SOURCES = editor.c
EDITOR_HEADERS =

all: x07-host editor

x07-host: $(SOURCES) $(HEADERS)
	$(CC) $(CFLAGS) $(CPPFLAGS) -o $@ $(SOURCES) $(LDLIBS)

editor: $(EDITOR_SOURCES) $(EDITOR_HEADERS)
	$(CC) $(CFLAGS) $(GTK_CFLAGS) -o $@ $(EDITOR_SOURCES) $(GTK_LIBS)

check: x07-host
	./x07-host --self-test-negatives

clean:
	rm -f x07-host editor

.PHONY: all check clean
