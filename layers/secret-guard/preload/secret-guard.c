/* secret-guard LD_PRELOAD
 *
 * Map arrives over a unix socket (RIG_SECRET_GUARD_SOCK, default
 * /run/secret-guard.sock). Lines are name<TAB>real<TAB>fake.
 *
 * execve/posix_spawn: argv fake→real, protected env names → real.
 * SSL_write / send / write (non-stdio): fake→real.
 * write/writev on fd 1 and 2: real→fake.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <unistd.h>

#define MAX_PAIRS 64
#define MAX_LEN 4096

typedef struct {
  char name[128];
  char real[MAX_LEN];
  char fake[MAX_LEN];
  size_t real_len;
  size_t fake_len;
} pair_t;

static pair_t pairs[MAX_PAIRS];
static int npairs;
static int loaded;
static int (*real_execve)(const char *, char *const[], char *const[]);
static int (*real_posix_spawn)(pid_t *, const char *, const posix_spawn_file_actions_t *,
                                const posix_spawnattr_t *, char *const[], char *const[]);
static ssize_t (*real_write)(int, const void *, size_t);
static ssize_t (*real_writev)(int, const struct iovec *, int);
static ssize_t (*real_send)(int, const void *, size_t, int);
static ssize_t (*real_sendto)(int, const void *, size_t, int, const struct sockaddr *, socklen_t);
static int (*real_SSL_write)(void *, const void *, int);
static int (*real_SSL_write_ex)(void *, const void *, size_t, size_t *);
static __thread int in_hook;

extern char **environ;

static int cmp_fake_len_desc(const void *a, const void *b) {
  const pair_t *pa = a;
  const pair_t *pb = b;
  if (pb->fake_len > pa->fake_len) return 1;
  if (pb->fake_len < pa->fake_len) return -1;
  return 0;
}

static int cmp_real_len_desc(const void *a, const void *b) {
  const pair_t *pa = a;
  const pair_t *pb = b;
  if (pb->real_len > pa->real_len) return 1;
  if (pb->real_len < pa->real_len) return -1;
  return 0;
}

static void parse_map(char *buf) {
  char *line = buf;
  while (line && *line && npairs < MAX_PAIRS) {
    char *nl = strchr(line, '\n');
    if (nl) *nl = 0;
    char *tab1 = strchr(line, '\t');
    if (!tab1) {
      line = nl ? nl + 1 : NULL;
      continue;
    }
    *tab1 = 0;
    char *tab2 = strchr(tab1 + 1, '\t');
    if (!tab2) {
      line = nl ? nl + 1 : NULL;
      continue;
    }
    *tab2 = 0;
    pair_t *p = &pairs[npairs];
    strncpy(p->name, line, sizeof(p->name) - 1);
    p->name[sizeof(p->name) - 1] = 0;
    strncpy(p->real, tab1 + 1, sizeof(p->real) - 1);
    p->real[sizeof(p->real) - 1] = 0;
    strncpy(p->fake, tab2 + 1, sizeof(p->fake) - 1);
    p->fake[sizeof(p->fake) - 1] = 0;
    p->real_len = strlen(p->real);
    p->fake_len = strlen(p->fake);
    if (p->real_len > 0 && p->fake_len > 0) npairs++;
    line = nl ? nl + 1 : NULL;
  }
}

static void load_map(void) {
  if (loaded) return;
  loaded = 1;
  real_execve = dlsym(RTLD_NEXT, "execve");
  real_posix_spawn = dlsym(RTLD_NEXT, "posix_spawn");
  real_write = dlsym(RTLD_NEXT, "write");
  real_writev = dlsym(RTLD_NEXT, "writev");
  real_send = dlsym(RTLD_NEXT, "send");
  real_sendto = dlsym(RTLD_NEXT, "sendto");
  real_SSL_write = dlsym(RTLD_NEXT, "SSL_write");
  real_SSL_write_ex = dlsym(RTLD_NEXT, "SSL_write_ex");

  const char *sock = getenv("RIG_SECRET_GUARD_SOCK");
  if (!sock || !*sock) sock = "/run/secret-guard.sock";
  int fd = socket(AF_UNIX, SOCK_STREAM, 0);
  if (fd < 0) return;
  struct sockaddr_un addr;
  memset(&addr, 0, sizeof(addr));
  addr.sun_family = AF_UNIX;
  snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", sock);
  if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
    close(fd);
    return;
  }
  char buf[MAX_PAIRS * (MAX_LEN * 2 + 160)];
  size_t off = 0;
  while (off + 1 < sizeof(buf)) {
    ssize_t n = read(fd, buf + off, sizeof(buf) - 1 - off);
    if (n <= 0) break;
    off += (size_t)n;
  }
  close(fd);
  buf[off] = 0;
  parse_map(buf);
}

__attribute__((constructor)) static void secret_guard_init(void) { load_map(); }

static char *replace_all(const char *in, int fake_to_real) {
  if (!in) return NULL;
  size_t in_len = strlen(in);
  size_t cap = in_len + 1;
  char *out = malloc(cap);
  if (!out) return NULL;
  memcpy(out, in, in_len + 1);
  pair_t order[MAX_PAIRS];
  memcpy(order, pairs, sizeof(pair_t) * (size_t)npairs);
  qsort(order, (size_t)npairs, sizeof(pair_t), fake_to_real ? cmp_fake_len_desc : cmp_real_len_desc);
  for (int i = 0; i < npairs; i++) {
    const char *from = fake_to_real ? order[i].fake : order[i].real;
    const char *to = fake_to_real ? order[i].real : order[i].fake;
    size_t from_len = fake_to_real ? order[i].fake_len : order[i].real_len;
    size_t to_len = fake_to_real ? order[i].real_len : order[i].fake_len;
    if (from_len == 0 || from_len != to_len) continue;
    char *hit = out;
    while ((hit = strstr(hit, from))) {
      memcpy(hit, to, to_len);
      hit += to_len;
    }
  }
  return out;
}

static void rewrite_buffer(char *buf, size_t len, int fake_to_real) {
  pair_t order[MAX_PAIRS];
  memcpy(order, pairs, sizeof(pair_t) * (size_t)npairs);
  qsort(order, (size_t)npairs, sizeof(pair_t), fake_to_real ? cmp_fake_len_desc : cmp_real_len_desc);
  for (int i = 0; i < npairs; i++) {
    const char *from = fake_to_real ? order[i].fake : order[i].real;
    const char *to = fake_to_real ? order[i].real : order[i].fake;
    size_t n = fake_to_real ? order[i].fake_len : order[i].real_len;
    if (n == 0 || n != (fake_to_real ? order[i].real_len : order[i].fake_len) || n > len)
      continue;
    for (size_t off = 0; off + n <= len; off++) {
      if (memcmp(buf + off, from, n) == 0) {
        memcpy(buf + off, to, n);
        off += n - 1;
      }
    }
  }
}

static char **rewrite_argv(char *const argv[]) {
  if (!argv) return NULL;
  int n = 0;
  while (argv[n]) n++;
  char **out = calloc((size_t)n + 1, sizeof(char *));
  if (!out) return NULL;
  for (int i = 0; i < n; i++) out[i] = replace_all(argv[i], 1);
  return out;
}

static char **rewrite_envp(char *const envp[]) {
  if (!envp) return NULL;
  int n = 0;
  while (envp[n]) n++;
  char **out = calloc((size_t)n + 1, sizeof(char *));
  if (!out) return NULL;
  for (int i = 0; i < n; i++) {
    const char *eq = strchr(envp[i], '=');
    int replaced = 0;
    if (eq) {
      size_t klen = (size_t)(eq - envp[i]);
      for (int p = 0; p < npairs; p++) {
        if (strlen(pairs[p].name) == klen && strncmp(envp[i], pairs[p].name, klen) == 0) {
          size_t sz = klen + 1 + pairs[p].real_len + 1;
          out[i] = malloc(sz);
          if (out[i]) snprintf(out[i], sz, "%s=%s", pairs[p].name, pairs[p].real);
          replaced = 1;
          break;
        }
      }
    }
    if (!replaced) out[i] = replace_all(envp[i], 1);
  }
  return out;
}

static void free_vec(char **v) {
  if (!v) return;
  for (int i = 0; v[i]; i++) free(v[i]);
  free(v);
}

int execve(const char *path, char *const argv[], char *const envp[]) {
  load_map();
  if (!real_execve) {
    errno = ENOSYS;
    return -1;
  }
  if (npairs == 0) return real_execve(path, argv, envp);
  char **a = rewrite_argv(argv);
  char **e = rewrite_envp(envp);
  int rc = real_execve(path, a ? a : argv, e ? e : envp);
  int saved = errno;
  free_vec(a);
  free_vec(e);
  errno = saved;
  return rc;
}

int execv(const char *path, char *const argv[]) { return execve(path, argv, environ); }

int posix_spawn(pid_t *pid, const char *path, const posix_spawn_file_actions_t *file_actions,
                const posix_spawnattr_t *attrp, char *const argv[], char *const envp[]) {
  load_map();
  if (!real_posix_spawn) {
    errno = ENOSYS;
    return -1;
  }
  if (npairs == 0) return real_posix_spawn(pid, path, file_actions, attrp, argv, envp);
  char **a = rewrite_argv(argv);
  char **e = rewrite_envp(envp);
  int rc = real_posix_spawn(pid, path, file_actions, attrp, a ? a : argv, e ? e : envp);
  free_vec(a);
  free_vec(e);
  return rc;
}

static int is_sock(int fd) {
  int type = 0;
  socklen_t len = sizeof(type);
  return getsockopt(fd, SOL_SOCKET, SO_TYPE, &type, &len) == 0;
}

ssize_t write(int fd, const void *buf, size_t count) {
  load_map();
  if (!real_write) {
    errno = ENOSYS;
    return -1;
  }
  if (in_hook || npairs == 0 || !buf || count == 0) return real_write(fd, buf, count);
  in_hook = 1;
  char *tmp = malloc(count);
  if (!tmp) {
    in_hook = 0;
    return real_write(fd, buf, count);
  }
  memcpy(tmp, buf, count);
  if (fd == 1 || fd == 2)
    rewrite_buffer(tmp, count, 0);
  else if (is_sock(fd))
    rewrite_buffer(tmp, count, 1);
  ssize_t rc = real_write(fd, tmp, count);
  int saved = errno;
  free(tmp);
  in_hook = 0;
  errno = saved;
  return rc;
}

ssize_t writev(int fd, const struct iovec *iov, int iovcnt) {
  load_map();
  if (!real_writev) {
    errno = ENOSYS;
    return -1;
  }
  if (in_hook || npairs == 0 || !iov || iovcnt <= 0) return real_writev(fd, iov, iovcnt);
  if (fd != 1 && fd != 2 && !is_sock(fd)) return real_writev(fd, iov, iovcnt);
  in_hook = 1;
  struct iovec *copy = calloc((size_t)iovcnt, sizeof(struct iovec));
  if (!copy) {
    in_hook = 0;
    return real_writev(fd, iov, iovcnt);
  }
  for (int i = 0; i < iovcnt; i++) {
    copy[i].iov_len = iov[i].iov_len;
    copy[i].iov_base = malloc(iov[i].iov_len);
    if (!copy[i].iov_base) {
      copy[i].iov_len = 0;
      continue;
    }
    memcpy(copy[i].iov_base, iov[i].iov_base, iov[i].iov_len);
    rewrite_buffer(copy[i].iov_base, iov[i].iov_len, (fd == 1 || fd == 2) ? 0 : 1);
  }
  ssize_t rc = real_writev(fd, copy, iovcnt);
  int saved = errno;
  for (int i = 0; i < iovcnt; i++) free(copy[i].iov_base);
  free(copy);
  in_hook = 0;
  errno = saved;
  return rc;
}

ssize_t send(int fd, const void *buf, size_t len, int flags) {
  load_map();
  if (!real_send) {
    errno = ENOSYS;
    return -1;
  }
  if (in_hook || npairs == 0 || !buf || len == 0) return real_send(fd, buf, len, flags);
  in_hook = 1;
  char *tmp = malloc(len);
  if (!tmp) {
    in_hook = 0;
    return real_send(fd, buf, len, flags);
  }
  memcpy(tmp, buf, len);
  rewrite_buffer(tmp, len, 1);
  ssize_t rc = real_send(fd, tmp, len, flags);
  int saved = errno;
  free(tmp);
  in_hook = 0;
  errno = saved;
  return rc;
}

ssize_t sendto(int fd, const void *buf, size_t len, int flags, const struct sockaddr *addr,
               socklen_t addrlen) {
  load_map();
  if (!real_sendto) {
    errno = ENOSYS;
    return -1;
  }
  if (in_hook || npairs == 0 || !buf || len == 0)
    return real_sendto(fd, buf, len, flags, addr, addrlen);
  in_hook = 1;
  char *tmp = malloc(len);
  if (!tmp) {
    in_hook = 0;
    return real_sendto(fd, buf, len, flags, addr, addrlen);
  }
  memcpy(tmp, buf, len);
  rewrite_buffer(tmp, len, 1);
  ssize_t rc = real_sendto(fd, tmp, len, flags, addr, addrlen);
  int saved = errno;
  free(tmp);
  in_hook = 0;
  errno = saved;
  return rc;
}

int SSL_write(void *ssl, const void *buf, int num) {
  load_map();
  if (!real_SSL_write) {
    errno = ENOSYS;
    return -1;
  }
  if (npairs == 0 || !buf || num <= 0) return real_SSL_write(ssl, buf, num);
  char *tmp = malloc((size_t)num);
  if (!tmp) return real_SSL_write(ssl, buf, num);
  memcpy(tmp, buf, (size_t)num);
  rewrite_buffer(tmp, (size_t)num, 1);
  int rc = real_SSL_write(ssl, tmp, num);
  free(tmp);
  return rc;
}

int SSL_write_ex(void *ssl, const void *buf, size_t num, size_t *written) {
  load_map();
  if (!real_SSL_write_ex) {
    errno = ENOSYS;
    return 0;
  }
  if (npairs == 0 || !buf || num == 0) return real_SSL_write_ex(ssl, buf, num, written);
  char *tmp = malloc(num);
  if (!tmp) return real_SSL_write_ex(ssl, buf, num, written);
  memcpy(tmp, buf, num);
  rewrite_buffer(tmp, num, 1);
  int rc = real_SSL_write_ex(ssl, tmp, num, written);
  free(tmp);
  return rc;
}
