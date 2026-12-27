/* Answers fuzz.py's questions with this machine's glibc. Same protocol as answer.rs. */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <locale.h>
#include <math.h>
#include <regex.h>
#include <setjmp.h>
#include <signal.h>
#include <sys/time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wctype.h>
static sigjmp_buf slow; static void late(int s) { siglongjmp(slow, 1); }
static void alarm_ms(int ms) { struct itimerval t = {{0, 0}, {0, ms * 1000}}; setitimer(ITIMER_REAL, &t, 0); }
static char *f[8]; static unsigned fl[8]; static char out[1 << 20];
int main(void) {
  signal(SIGALRM, late);
  size_t cap = 1 << 28, n = 0, k; char *b = malloc(cap);
  while ((k = fread(b + n, 1, cap - n, stdin))) n += k;
  for (size_t i = 0; i < n;) {
    char op = b[i]; int c = b[i + 1]; i += 2;
    for (int j = 0; j < c; j++) { memcpy(&fl[j], b + i, 4); f[j] = malloc(fl[j] + 1); memcpy(f[j], b + i + 4, fl[j]); f[j][fl[j]] = 0; i += 4 + fl[j]; }
    int l = 0;
    if (op == 'R') {
      static char cur[40]; if (strcmp(cur, f[0])) setlocale(LC_ALL, strcpy(cur, f[0]));
      regex_t r; regmatch_t m[10];
      if (sigsetjmp(slow, 1)) l = sprintf(out, "slow"); /* glibc can take forever on back-references */
      else if (alarm_ms(200), regcomp(&r, f[2], REG_EXTENDED | (*f[1] == '1' ? REG_ICASE : 0))) l = sprintf(out, "err");
      else { int e = regexec(&r, f[3], 10, m, 0); if (e) l = sprintf(out, e == 1 ? "no" : "fail"); else for (int g = 0; g <= (int)r.re_nsub && g < 10; g++) l += sprintf(out + l, "(%d,%d)", m[g].rm_so, m[g].rm_eo); regfree(&r); }
      alarm_ms(0);
    } else if (op == 'N') {
      char *e, fm[40]; long double v = strtold(f[4], &e); l = sprintf(out, "%d ", (int)(e - f[4]));
      sprintf(fm, "%%%s%s%s%sL%s", f[0], strcmp(f[1], "0") ? f[1] : "", *f[2] ? "." : "", f[2], f[3]); l += snprintf(out + l, sizeof out - l, fm, v);
    } else if (op == 'T') {
      setlocale(LC_ALL, f[0]); if (strcmp(f[1], "-")) setenv("TZ", f[1], 1); else unsetenv("TZ");
      tzset(); time_t t = atol(f[3]); struct tm tm; localtime_r(&t, &tm); l = strftime(out, sizeof out, f[2], &tm);
    } else if (op == 'K') { setlocale(LC_ALL, f[0]); int c = strcoll(f[1], f[2]); l = sprintf(out, "%d", (c > 0) - (c < 0)); }
    else if (op == 'C') {
      setlocale(LC_ALL, "en_US.UTF-8"); wint_t w = atoi(f[0]); int m = 0;
      int (*is[])(wint_t) = {iswalpha, iswdigit, iswalnum, iswupper, iswlower, iswspace, iswblank, iswpunct, iswprint, iswgraph, iswcntrl, iswxdigit};
      for (int j = 0; j < 12; j++) if (is[j](w)) m |= 1 << j;
      l = sprintf(out, "%d %d %d", m, towupper(w), towlower(w));
    } else if (op == 'M') {
      char *p = memmem(f[0], fl[0], f[1], fl[1]), *q = memchr(f[0], fl[1] ? f[1][0] : 0, fl[0]);
      int d = memcmp(f[0], f[1], fl[0] < fl[1] ? fl[0] : fl[1]); if (!d) d = (fl[0] > fl[1]) - (fl[0] < fl[1]);
      l = sprintf(out, "%ld %ld %d", p ? p - f[0] : -1L, q ? q - f[0] : -1L, (d > 0) - (d < 0));
    } else if (op == 'A') {
      unsigned char a[16]; int z = 0; if (inet_aton(f[0], (void *)a)) z = 4; else if (inet_pton(AF_INET6, f[0], a)) z = 16;
      if (!z) l = sprintf(out, "none"); else { l = sprintf(out, "["); for (int j = 0; j < z; j++) l += sprintf(out + l, j ? ", %d" : "%d", a[j]); l += sprintf(out + l, "]"); }
    }
    fwrite(&l, 4, 1, stdout); fwrite(out, 1, l, stdout); fflush(stdout);
    for (int j = 0; j < c; j++) free(f[j]);
  }
}
