#include <idc.idc>

static dump_func(f, ea) {
    auto p, end, n;
    p = get_func_attr(ea, FUNCATTR_START);
    end = get_func_attr(ea, FUNCATTR_END);
    if (p == BADADDR) { p = ea; end = ea + 0x500; }
    fprintf(f, "\nFUNCTION %X start=%X end=%X name=%s\n", ea, p, end, get_func_name(p));
    for (n = 0; n < 180 && p != BADADDR && p < end; n++) {
        fprintf(f, "%X %s\n", p, generate_disasm_line(p, 0));
        p = next_head(p, end);
    }
}

static dump_xrefs(f, ea) {
    auto x;
    fprintf(f, "\nXREFS %X\n", ea);
    for (x = get_first_cref_to(ea); x != BADADDR; x = get_next_cref_to(ea, x))
        fprintf(f, "CODE %X %s\n", x, get_func_name(x));
    for (x = get_first_dref_to(ea); x != BADADDR; x = get_next_dref_to(ea, x))
        fprintf(f, "DATA %X\n", x);
}

static main() {
    auto f, i, ea, targets;
    auto_wait();
    f = fopen("C:\\yandere-rust\\target\\research\\scene_material_ida.txt", "w");
    targets = object();
    targets[0] = 0x18007D7C0;
    targets[1] = 0x18007D750;
    targets[2] = 0x18007D7A0;
    targets[3] = 0x18007D370;
    targets[4] = 0x18007D490;
    targets[5] = 0x18007C9C0;
    targets[6] = 0x180077D50;
    targets[7] = 0x180077F60;
    targets[8] = 0x180059FC0;
    targets[9] = 0x18005B030;
    targets[10] = 0x18005AED0;
    targets[11] = 0x18005AEE0;
    for (i = 0; i < 12; i++) {
        ea = targets[i];
        dump_xrefs(f, ea);
        dump_func(f, ea);
    }
    fprintf(f, "\nVTABLE REGION\n");
    for (ea = 0x1805E5A80; ea < 0x1805E5E20; ea = ea + 8)
        fprintf(f, "%X %X %s\n", ea, get_qword(ea), get_func_name(get_qword(ea)));
    fclose(f);
    qexit(0);
}
