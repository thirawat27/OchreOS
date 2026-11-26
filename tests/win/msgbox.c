/* msgbox.c: a GUI-subsystem program that only shows message boxes. */
#include <windows.h>

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show)
{
    int r = MessageBoxA(NULL, "Hello from a Windows program!\nDo you like Ochre?", "winrun", MB_YESNO | MB_ICONQUESTION);
    MessageBoxW(NULL, r == IDYES ? L"You said yes. \x0e2a\x0e27\x0e31\x0e2a\x0e14\x0e35" : L"You said no.", L"Answer", MB_OK);
    return r;
}
