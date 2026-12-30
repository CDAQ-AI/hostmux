/* Loaded into a test program by scripts/ci/no-detach.sh: ends it at the first thread that it
 * detaches, says where, and writes the same to the file that HOSTMUX_DETACHED names. src/threads.rs
 * says why no thread may be detached. With -DPROGRAM it is a program that detaches one. */
#define _GNU_SOURCE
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
static void tell(int to) {
    static const char what[] = "a thread is detached here (src/threads.rs says why none may be):\n";
    void *calls[48];
    int count = backtrace(calls, 48);
    if (write(to, what, strlen(what)) > 0) backtrace_symbols_fd(calls, count, to);
}

int pthread_detach(pthread_t thread) {
    const char *file = getenv("HOSTMUX_DETACHED");
    int to = file ? open(file, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600) : -1;
    (void)thread;
    tell(STDERR_FILENO);
    if (to >= 0) tell(to);
    abort();
}
#endif
