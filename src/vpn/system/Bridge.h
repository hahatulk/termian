#include <stdint.h>
#include <stddef.h>

const void *termian_core_start(uint64_t id, const void *bytes, size_t count);
void termian_core_stop(const void *core);
void termian_core_send(const void *core, const void *bytes, size_t count);
