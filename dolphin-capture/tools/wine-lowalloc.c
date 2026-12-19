/* Wine test shim for Dolphin 4.x: Windows hands VirtualAlloc(NULL) low addresses, Wine hands
 * out ~500 GB ones, and Dolphin's x64 JIT panics when its code lands above 2 GB.
 *
 * Loaded through AppInit_DLLs; patches the main exe's VirtualAlloc import so small
 * NULL-address allocations are tried below 2 GB first. Build:
 *   x86_64-w64-mingw32-gcc -shared -O2 wine-lowalloc.c -o lowalloc.dll
 */
#include <windows.h>
#include <stdio.h>

static LPVOID(WINAPI *real_alloc)(LPVOID, SIZE_T, DWORD, DWORD);
static SIZE_T cursor = 0x10000000;

static LPVOID WINAPI low_alloc(LPVOID addr, SIZE_T size, DWORD type, DWORD prot) {
  if (!addr && size <= 0x20000000 && (type & (MEM_COMMIT | MEM_RESERVE))) {
    for (int i = 0; i < 256 && cursor + size < 0x70000000; i++) {
      SIZE_T at = cursor;
      cursor = (cursor + size + 0xFFFF) & ~(SIZE_T)0xFFFF;
      LPVOID p = real_alloc((LPVOID)at, size, type | MEM_RESERVE, prot);
      if (p) {
        fprintf(stderr, "lowalloc: %#zx bytes -> %p\n", size, p);
        return p;
      }
    }
  }
  LPVOID p = real_alloc(addr, size, type, prot);
  if (!addr) fprintf(stderr, "lowalloc: passthrough %#zx bytes -> %p\n", size, p);
  return p;
}

static LPVOID(WINAPI *real_map)(HANDLE, DWORD, DWORD, DWORD, SIZE_T, LPVOID);

static LPVOID WINAPI logged_map(HANDLE h, DWORD acc, DWORD hi, DWORD lo, SIZE_T n, LPVOID base) {
  static SIZE_T map_cursor = 0x50000000;
  LPVOID p = NULL;
  /* Wine puts a NULL-base view exactly where Dolphin just freed its 4 GB reservation, so the
   * fixed-address views it maps next collide with it. Windows doesn't. */
  if (!base && n <= 0x20000000) {
    for (int i = 0; i < 64 && !p && map_cursor + n < 0x70000000; i++) {
      SIZE_T at = map_cursor;
      map_cursor = (map_cursor + n + 0xFFFF) & ~(SIZE_T)0xFFFF;
      p = real_map(h, acc, hi, lo, n, (LPVOID)at);
    }
  }
  if (!p) p = real_map(h, acc, hi, lo, n, base);
  fprintf(stderr, "lowalloc: MapViewOfFileEx off %#x:%#x len %#zx at %p -> %p (err %lu)\n", hi, lo,
          n, base, p, p ? 0 : GetLastError());
  return p;
}

static void patch_slot(ULONG_PTR *t, void *fn) {
  DWORD old;
  VirtualProtect(t, sizeof *t, PAGE_READWRITE, &old);
  *t = (ULONG_PTR)fn;
  VirtualProtect(t, sizeof *t, old, &old);
}

static void patch_imports(void) {
  BYTE *base = (BYTE *)GetModuleHandleW(NULL);
  IMAGE_NT_HEADERS *nt = (IMAGE_NT_HEADERS *)(base + ((IMAGE_DOS_HEADER *)base)->e_lfanew);
  IMAGE_DATA_DIRECTORY dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
  real_alloc = (void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "VirtualAlloc");
  fprintf(stderr, "lowalloc: loaded, VirtualAlloc=%p\n", (void *)real_alloc);
  real_map = (void *)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "MapViewOfFileEx");
  if (!dir.VirtualAddress || !real_alloc) return;
  for (IMAGE_IMPORT_DESCRIPTOR *d = (void *)(base + dir.VirtualAddress); d->Name; d++) {
    for (ULONG_PTR *t = (ULONG_PTR *)(base + d->FirstThunk); *t; t++) {
      if (*t == (ULONG_PTR)real_alloc) {
        patch_slot(t, low_alloc);
        fprintf(stderr, "lowalloc: patched VirtualAlloc slot %p\n", (void *)t);
      } else if (real_map && *t == (ULONG_PTR)real_map) {
        patch_slot(t, logged_map);
        fprintf(stderr, "lowalloc: patched MapViewOfFileEx slot %p\n", (void *)t);
      }
    }
  }
}

BOOL WINAPI DllMain(HINSTANCE h, DWORD reason, LPVOID r) {
  if (reason == DLL_PROCESS_ATTACH) {
    DisableThreadLibraryCalls(h);
    patch_imports();
  }
  return TRUE;
}
