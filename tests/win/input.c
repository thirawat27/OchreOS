/* input.c: reads a line from the console. */
#include <stdio.h>
#include <string.h>

int main(void)
{
    char name[64];
    printf("What is your name? ");
    fflush(stdout);
    if (!fgets(name, sizeof name, stdin))
        return 1;
    name[strcspn(name, "\r\n")] = 0;
    printf("Hello, %s!\n", name);
    return 0;
}
