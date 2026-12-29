/* Prints the size, alignment and member offsets of the types in <wmistr.h>
 * that have unsized arrays in a union. MIT licence. */
#include <windows.h>
#include <wmistr.h>
#include <stdio.h>
#include <stddef.h>
int main(void) {
    printf("WNODE_ALL_DATA %d %d\n", (int)sizeof(WNODE_ALL_DATA), (int)_Alignof(WNODE_ALL_DATA));
    printf("WNODE_ALL_DATA.OffsetInstanceDataAndLength %d\n", (int)offsetof(WNODE_ALL_DATA, OffsetInstanceDataAndLength));
    printf("WNODE_EVENT_REFERENCE %d %d\n", (int)sizeof(WNODE_EVENT_REFERENCE), (int)_Alignof(WNODE_EVENT_REFERENCE));
    printf("WNODE_EVENT_REFERENCE.TargetInstanceName %d\n", (int)offsetof(WNODE_EVENT_REFERENCE, TargetInstanceName));
    return 0;
}
