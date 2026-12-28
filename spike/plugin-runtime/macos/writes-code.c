// The control of M17: runs code it wrote itself, as a compiler does, without
// MAP_JIT and without an entitlement. Signed with the hardened runtime it
// must die. Where it lives, the machine does not enforce the signature, and
// a guest that runs there proves nothing.
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include <libkern/OSCacheControl.h>

int main(void) {
#if defined(__aarch64__)
    const uint32_t code[] = {0x52800540, 0xd65f03c0}; // mov w0, #42; ret
#else
    const uint8_t code[] = {0xb8, 42, 0, 0, 0, 0xc3}; // mov eax, 42; ret
#endif
    void *page = mmap(0, 16384, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (page == MAP_FAILED) return 1;
    memcpy(page, code, sizeof code);
    if (mprotect(page, 16384, PROT_READ | PROT_EXEC) != 0) return 1;
    sys_icache_invalidate(page, sizeof code);
    return ((int (*)(void))page)() == 42 ? 0 : 1;
}
