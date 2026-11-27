/* Calls particular to Ochre, with no standard equivalent. */
#ifndef _OCHRE_OCHRE_H
#define _OCHRE_OCHRE_H
#include <_ochre.h>
_OCHRE_BEGIN
/* This program may crash on purpose (a test): the desktop shows no
 * "stopped working" dialog when it does. Returns 0. */
int ochre_expect_crash(void);
_OCHRE_END
#endif
