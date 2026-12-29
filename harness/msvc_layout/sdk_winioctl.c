/* Prints the size, alignment and member offsets of the types in <winioctl.h>
 * that have unsized arrays in a union. MIT licence. */
#include <windows.h>
#include <winioctl.h>
#include <stdio.h>
#include <stddef.h>
int main(void) {
    printf("STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE %d %d\n", (int)sizeof(STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE), (int)_Alignof(STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE));
    printf("STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE.Lev1Depends %d\n", (int)offsetof(STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE, Lev1Depends));
    printf("STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE.Lev2Depends %d\n", (int)offsetof(STORAGE_QUERY_DEPENDENT_VOLUME_RESPONSE, Lev2Depends));
    return 0;
}
