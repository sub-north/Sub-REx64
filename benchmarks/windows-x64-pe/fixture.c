/* Small x86-64 PE fixture for the Windows recompile-and-compare gate. */
__declspec(dllexport) int zAdd(int a, int b) {
    return a + b;
}

__declspec(dllexport) int zMix(int a, int b) {
    if (a > b) return a * 3 - b;
    return b * 5 + a;
}

__declspec(dllexport) int zSumTo(int n) {
    int s = 0;
    for (int i = 1; i <= n; i++) s += i;
    return s;
}

__declspec(dllexport) unsigned zLoop(unsigned n, unsigned seed) {
    unsigned x = seed;
    for (unsigned i = 0; i < n; i++) x = x * 1664525u + 1013904223u;
    return x;
}

__declspec(dllexport) int zSwitch(int x) {
    switch (x) {
    case 0: return 7;
    case 1: return 11;
    case 2: return 19;
    case 3: return 23;
    default: return x * 3 - 1;
    }
}

__declspec(dllexport) int zStore(int *out, int x) {
    if (out == 0) return -1;
    *out = x * 3 + 1;
    return x;
}
