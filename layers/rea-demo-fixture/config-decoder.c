#include <stdio.h>
#include <string.h>

/* Each byte of the expected token XOR 0x2a, so `strings` does not show it. */
static const unsigned char expected[] = {
  0x58, 0x4f, 0x5c, 0x4f, 0x58, 0x59, 0x4f, 0x07, 0x43, 0x5e, 0x07, 0x45, 0x41
};

__attribute__((noinline))
static int decode(const char *token) {
  size_t len = strlen(token);
  if (len != sizeof(expected)) {
    return 0;
  }
  for (size_t i = 0; i < sizeof(expected); i++) {
    if ((unsigned char)(token[i] ^ 0x2a) != expected[i]) {
      return 0;
    }
  }
  return 1;
}

int main(int argc, char **argv) {
  if (argc != 2 || !decode(argv[1])) {
    puts("no");
    return 1;
  }
  puts("ok");
  return 0;
}
