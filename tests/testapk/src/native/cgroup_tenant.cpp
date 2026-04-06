#include <android/log.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <vm_main.h>
#include <vm_payload.h>

constexpr char TAG[] = "testcgroups";
constexpr char MLOCKERR[] = "failed to mlock memory";
constexpr size_t sizeBytes = 85 * 1024 * 1024;

extern "C" int AVmPayload_main() {
    uint8_t* mem = (uint8_t*)malloc(sizeBytes);

    if (mlock(mem, sizeBytes) != 0) {
        __android_log_write(ANDROID_LOG_WARN, TAG, MLOCKERR);
    }
    memset(mem, 1, sizeBytes);
    // Give the kernel some time to print the cgroup memory.high event
    // before we notify the payload is ready and the test stops the VM.
    usleep(10);

    AVmPayload_notifyPayloadReady();

    for (;;) {
        pause();
    }
    return 0;
}
