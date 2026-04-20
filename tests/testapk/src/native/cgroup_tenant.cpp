#include <android/log.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <vm_main.h>
#include <vm_payload.h>

#include <algorithm>

constexpr char TAG[] = "testcgroups";
constexpr size_t sizeBytes = 85 * 1024 * 1024;
constexpr size_t chunkBytes = 1 * 1024 * 1024;

extern "C" int AVmPayload_main() {
    uint8_t* mem = (uint8_t*)malloc(sizeBytes);

    // TODO: Investigate why mlock fails after 8MB. b/505370620
    for (size_t offset = 0; offset < sizeBytes; offset += chunkBytes) {
        size_t current_chunk = std::min(chunkBytes, sizeBytes - offset);
        memset(mem + offset, 1, current_chunk);
        if (mlock(mem + offset, current_chunk) != 0) {
            __android_log_print(ANDROID_LOG_WARN, TAG, "failed to mlock chunk at offset %zu: %s",
                                offset, strerror(errno));
        }
    }
    // Give the kernel some time to print the cgroup memory.high event
    // before we notify the payload is ready and the test stops the VM.
    usleep(10);

    AVmPayload_notifyPayloadReady();

    for (;;) {
        pause();
    }
    return 0;
}
