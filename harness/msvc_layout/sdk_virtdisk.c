/* Prints the size, alignment and member offsets of the types in <virtdisk.h>
 * that have unsized arrays in a union. MIT licence. */
#include <windows.h>
#include <virtdisk.h>
#include <stdio.h>
#include <stddef.h>
int main(void) {
    printf("STORAGE_DEPENDENCY_INFO %d %d\n", (int)sizeof(STORAGE_DEPENDENCY_INFO), (int)_Alignof(STORAGE_DEPENDENCY_INFO));
    printf("STORAGE_DEPENDENCY_INFO.Version1Entries %d\n", (int)offsetof(STORAGE_DEPENDENCY_INFO, Version1Entries));
    printf("STORAGE_DEPENDENCY_INFO.Version2Entries %d\n", (int)offsetof(STORAGE_DEPENDENCY_INFO, Version2Entries));
    return 0;
}
