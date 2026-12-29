/*
 * Stand-in for <sys/wait.h> in the Windows build of One True AWK. On
 * Windows system() returns the command's exit code itself. This file is
 * part of this repository (MIT licence).
 */
#include <io.h>

#define WIFEXITED(s) 1
#define WEXITSTATUS(s) (s)
#define WIFSIGNALED(s) 0
#define WTERMSIG(s) 0
#ifndef S_ISDIR
#define S_ISDIR(m) (((m) & _S_IFMT) == _S_IFDIR)
#endif

#undef popen
#undef pclose
#undef fileno
#define popen _popen
#define pclose _pclose
#define fileno _fileno

/* AWK marks its files close-on-exec; that is left out here. */
#define F_SETFD 2
#define FD_CLOEXEC 1
#define fcntl(fd, cmd, arg) ((void)(fd), (void)(cmd), (void)(arg), 0)
