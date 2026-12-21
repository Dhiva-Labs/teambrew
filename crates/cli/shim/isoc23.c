/* A static musl build compiled with the system gcc (scripts/build-static.sh,
 * no musl-gcc here): glibc 2.38+ headers turn strtol and sscanf into their
 * C23 names in C code that defines _GNU_SOURCE (aws-lc does). musl has no
 * such names, so they are forwarded to the plain functions here. With
 * musl-gcc (CI) none of this is used. */
#include <stdarg.h>

/* Declared here, not from glibc's headers, which would rename them again. */
long strtol(const char *, char **, int);
unsigned long strtoul(const char *, char **, int);
long long strtoll(const char *, char **, int);
unsigned long long strtoull(const char *, char **, int);
int vsscanf(const char *, const char *, va_list);

long __isoc23_strtol(const char *s, char **end, int base) { return strtol(s, end, base); }
unsigned long __isoc23_strtoul(const char *s, char **end, int base) { return strtoul(s, end, base); }
long long __isoc23_strtoll(const char *s, char **end, int base) { return strtoll(s, end, base); }
unsigned long long __isoc23_strtoull(const char *s, char **end, int base) { return strtoull(s, end, base); }
int __isoc23_sscanf(const char *s, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  int n = vsscanf(s, fmt, ap);
  va_end(ap);
  return n;
}
