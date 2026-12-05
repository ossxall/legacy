CC ?= cc
CFLAGS ?= -O2 -Wall -Wextra -Wpedantic -std=c11
CURL_CFLAGS := $(shell pkg-config --cflags libcurl 2>/dev/null || curl-config --cflags 2>/dev/null)
CURL_LIBS := $(shell pkg-config --libs libcurl 2>/dev/null || curl-config --libs 2>/dev/null)

ifeq ($(strip $(CURL_LIBS)),)
CURL_LIBS = -lcurl
endif

.PHONY: all clean

all: query

query: query.c
	$(CC) $(CFLAGS) $(CURL_CFLAGS) -o $@ $< $(CURL_LIBS)

clean:
	rm -f query
