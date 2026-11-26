OUTPUT_FORMAT(elf64-littleaarch64)
ENTRY(kernel_entry)

PHDRS
{
    limine_requests PT_LOAD;
    text PT_LOAD;
    rodata PT_LOAD;
    data PT_LOAD;
}

SECTIONS
{
    . = 0xffffffff80000000;
    __kernel_start = .;

    .limine_requests : {
        KEEP(*(.limine_requests_start))
        KEEP(*(.limine_requests))
        KEEP(*(.limine_requests_end))
    } :limine_requests

    . = ALIGN(0x1000);
    __text_start = .;
    .text : {
        *(.text.boot)
        *(.text .text.*)
    } :text
    . = ALIGN(0x1000);
    __text_end = .;

    __rodata_start = .;
    .rodata : {
        *(.rodata .rodata.*)
    } :rodata
    .eh_frame_hdr : { *(.eh_frame_hdr) } :rodata
    .eh_frame : { KEEP(*(.eh_frame)) } :rodata
    . = ALIGN(0x1000);
    __rodata_end = .;

    __data_start = .;
    .data : {
        *(.data .data.*)
        *(.got .got.*)
    } :data
    .bss : {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        __bss_end = .;
    } :data
    . = ALIGN(0x1000);
    __data_end = .;
    __kernel_end = .;

    /DISCARD/ : {
        *(.note .note.*)
        *(.comment)
    }
}
