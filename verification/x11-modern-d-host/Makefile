# Builds against the installed xserver-abi package only.
CC ?= cc
CFLAGS ?= -O2 -std=c11 -D_GNU_SOURCE -Wall -Wextra -Werror -I/usr/include/libxserver
LDLIBS ?= -L/usr/lib -lxserver

all: v1 v2

v1: v1.c common.c common.h
	$(CC) $(CFLAGS) -o $@ v1.c common.c $(LDLIBS)

v2: v2.c common.c common.h
	$(CC) $(CFLAGS) -o $@ v2.c common.c $(LDLIBS)

clean:
	rm -f v1 v2

.PHONY: all clean
