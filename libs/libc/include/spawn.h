/* Starting programs (POSIX posix_spawn). The new program gets this one's
 * descriptors 0, 1 and 2 (after the file actions, which may only target
 * those three) and its working directory. Bare names are looked up in
 * /sys/apps and /home/apps. envp is not passed on: programs do not share
 * an environment. No attribute flags are supported. */
#ifndef _SPAWN_H
#define _SPAWN_H
#include <_ochre.h>
#include <sys/types.h>
_OCHRE_BEGIN
typedef struct {
    int __used;
    int __act[8][3];
    char *__paths[8];
    int __flags[8];
    unsigned __modes[8];
} posix_spawn_file_actions_t;
typedef struct { int __flags; } posix_spawnattr_t;
int posix_spawn(pid_t *restrict pid, const char *restrict path, const posix_spawn_file_actions_t *fa,
                const posix_spawnattr_t *restrict attr, char *const argv[restrict], char *const envp[restrict]);
int posix_spawnp(pid_t *restrict pid, const char *restrict file, const posix_spawn_file_actions_t *fa,
                 const posix_spawnattr_t *restrict attr, char *const argv[restrict], char *const envp[restrict]);
int posix_spawn_file_actions_init(posix_spawn_file_actions_t *fa);
int posix_spawn_file_actions_destroy(posix_spawn_file_actions_t *fa);
int posix_spawn_file_actions_adddup2(posix_spawn_file_actions_t *fa, int fd, int new_fd);
int posix_spawn_file_actions_addclose(posix_spawn_file_actions_t *fa, int fd);
int posix_spawn_file_actions_addopen(posix_spawn_file_actions_t *restrict fa, int fd, const char *restrict path, int flags, mode_t mode);
int posix_spawnattr_init(posix_spawnattr_t *a);
int posix_spawnattr_destroy(posix_spawnattr_t *a);
_OCHRE_END
#endif
