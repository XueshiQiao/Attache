// TailscaleCheck: runs libtailscale's local test control server (with DERP and STUN, all on
// 127.0.0.1), prints its URL, and stays up until killed.
#include <stdio.h>
#include <unistd.h>
#include <stddef.h>
extern int run_control(char* buf, size_t buflen);
int main(void) {
    char url[1024];
    if (run_control(url, sizeof url) != 0) { fprintf(stderr, "run_control failed\n"); return 1; }
    printf("%s\n", url);
    fflush(stdout);
    for (;;) pause();
}
