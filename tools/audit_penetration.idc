#include <idc.idc>
static dump(f, ea) {
    auto p, end, n;
    p = get_func_attr(ea, FUNCATTR_START);
    end = get_func_attr(ea, FUNCATTR_END);
    if (p == BADADDR) { p = ea; end = ea + 2048; }
    fprintf(f, "FUNCTION %X\n", p);
    for (n=0; n<420 && p<end; n++) {
        fprintf(f, "%X %s\n", p, generate_disasm_line(p, 0));
        p = next_head(p, end);
    }
}
static main() {
    auto f, x, n, base;
    auto_wait();
    f = fopen(ARGV[1], "w");
    base = get_imagebase();
    dump(f, base+0x8859B0);
    dump(f, base+0x8A1B80);
    dump(f, base+0x87F0A0);
    dump(f, base+0x883380);
    for (x=get_first_cref_to(base+0x87F0A0),n=0; x!=BADADDR && n<16; x=get_next_cref_to(base+0x87F0A0,x),n++) {
        fprintf(f, "CONSTRUCTOR CALLER %X\n",x);
        dump(f,x);
    }
    fclose(f);
    qexit(0);
}
