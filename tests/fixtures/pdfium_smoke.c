/* Build for baseline x86-64 and run under qemu-x86_64 -cpu Denverton. */
#include <cpuid.h>
#include <stdio.h>

#include "fpdfview.h"

int main(int argc, char **argv) {
    unsigned eax, ebx, ecx, edx;
    if (argc != 2 || !__get_cpuid(1, &eax, &ebx, &ecx, &edx) ||
        (ecx & bit_AVX)) {
        fputs("expected an x86 CPU without AVX and a synthetic PDF path\n", stderr);
        return 1;
    }
    FPDF_InitLibrary();
    FPDF_DOCUMENT document = FPDF_LoadDocument(argv[1], NULL);
    if (!document) return 2;
    FPDF_PAGE page = FPDF_LoadPage(document, 0);
    if (!page) return 3;
    FPDF_BITMAP bitmap = FPDFBitmap_Create(64, 80, 0);
    if (!bitmap || !FPDFBitmap_FillRect(bitmap, 0, 0, 64, 80, 0xffffffff))
        return 4;
    FPDF_RenderPageBitmap(bitmap, page, 0, 0, 64, 80, 0,
                          FPDF_ANNOT | FPDF_RENDER_LIMITEDIMAGECACHE);
    const unsigned char *pixels = FPDFBitmap_GetBuffer(bitmap);
    if (!pixels) return 5;
    const unsigned char *center = pixels + 40 * FPDFBitmap_GetStride(bitmap) + 32 * 4;
    int matched = center[2] > 200 && center[1] < 25 && center[0] < 25;
    printf("cpuid.1:ecx=%08x AVX=0 pages=%d bitmap=64x80 center RGB=%u,%u,%u\n",
           ecx, FPDF_GetPageCount(document), center[2], center[1], center[0]);
    FPDFBitmap_Destroy(bitmap);
    FPDF_ClosePage(page);
    FPDF_CloseDocument(document);
    FPDF_DestroyLibrary();
    return matched ? 0 : 6;
}
