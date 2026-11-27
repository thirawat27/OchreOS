#ifndef _SYS_UIO_H
#define _SYS_UIO_H
#include <_ochre.h>
#include <sys/types.h>
_OCHRE_BEGIN
struct iovec { void *iov_base; size_t iov_len; };
ssize_t readv(int fd, const struct iovec *iov, int n);
ssize_t writev(int fd, const struct iovec *iov, int n);
_OCHRE_END
#endif
