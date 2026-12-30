/* Loaded into the test programs by scripts/ci/no-detach.sh. It writes to the file that
 * HOSTMUX_DETACHED names where a thread is detached, and detaches it, so that the program goes on
 * and says what it has to say. src/threads.rs says why no thread may be detached. With -DPROGRAM
 * it is a program that detaches one. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <execinfo.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#ifdef PROGRAM
static void *nothing(void *it) { return it; }

int main(void) {
    pthread_t thread;
    return pthread_create(&thread, NULL, nothing, NULL) || pthread_detach(thread);
}
#else
int pthread_detach(pthread_t thread) {
    static const char what[] = "a thread is detached here:\n";
    int (*detach)(pthread_t) = (int (*)(pthread_t))dlsym(RTLD_NEXT, "pthread_detach");
    const char *file = getenv("HOSTMUX_DETACHED");
    int to = file ? open(file, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600) : -1;
    void *calls[48];
    /* What cannot be noted must not go by unseen. */
    if (!detach || to < 0 || write(to, what, strlen(what)) < 0) abort();
    backtrace_symbols_fd(calls, backtrace(calls, 48), to);
    close(to);
    return detach(thread);
}
#endif
