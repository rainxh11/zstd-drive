// Static workspaces only. Fail closed if a future change requests a heap.
#define ZSTD_DEPS_MALLOC
#define ZSTD_malloc(n) ((void*)0)
#define ZSTD_calloc(n,s) ((void*)0)
#define ZSTD_free(p) ((void)0)
#define XXH_NO_STDLIB
#include <stdlib.h>
