# Builds against the installed xserver-abi package and libdrm only.
CC ?= cc
PKG_CONFIG ?= pkg-config
CFLAGS ?= -O2 -std=c11 -D_GNU_SOURCE -Wall -Wextra -Werror
FIXTURE_REVISION := $(shell git rev-parse HEAD 2>/dev/null || printf unknown)
FIXTURE_DIRTY := $(shell git status --porcelain -- . 2>/dev/null | head -n 1)
ifneq ($(FIXTURE_DIRTY),)
FIXTURE_REVISION := $(FIXTURE_REVISION)-dirty
endif
CPPFLAGS ?= -I/usr/include/libxserver $(shell $(PKG_CONFIG) --cflags libdrm)
CPPFLAGS += -DGPU_HOST_FIXTURE_REVISION=\"$(FIXTURE_REVISION)\"
LDLIBS ?= -L/usr/lib -lxserver $(shell $(PKG_CONFIG) --libs libdrm)

SOURCES = gpu-host.c kms.c wire.c evidence.c identity.c
HEADERS = gpu-host.h kms.h wire.h identity.h

all: gpu-host

gpu-host: $(SOURCES) $(HEADERS)
	$(CC) $(CFLAGS) $(CPPFLAGS) -o $@ $(SOURCES) $(LDLIBS)

check: gpu-host
	./gpu-host --self-test-negatives

clean:
	rm -f gpu-host

.PHONY: all check clean
