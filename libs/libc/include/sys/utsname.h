#ifndef _SYS_UTSNAME_H
#define _SYS_UTSNAME_H
#include <_ochre.h>
_OCHRE_BEGIN
struct utsname { char sysname[65], nodename[65], release[65], version[65], machine[65]; };
int uname(struct utsname *u);
_OCHRE_END
#endif
