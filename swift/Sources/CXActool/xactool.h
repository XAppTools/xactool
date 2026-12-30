#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

// Buffers are borrowed only during the call. Output kind is file, plist,
// warning, tool report or error (0 through 4). Pixels are premultiplied RGBA.
typedef void (*XACOutput)(void *, uint8_t, const uint8_t *, size_t, const uint8_t *, size_t);
typedef bool (*XACRender)(void *, const uint8_t *, size_t, uint32_t, uint32_t, uint8_t *, size_t);
bool xactool_run(const uint8_t *, size_t, void *, XACOutput, XACRender);
