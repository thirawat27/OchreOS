/* hello.c: the smallest console test for winrun. */
#include <stdio.h>

int main(void)
{
    printf("Hello from Windows! %d %s %x %5.2f %p\n", 42, "str", 0xbeef, 3.14159, (void *)0x1234);
    puts("puts works");
    putchar('!');
    putchar('\n');
    return 7;
}
