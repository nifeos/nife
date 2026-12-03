echo nife: the served boot script is driving this boot, milestone 257
setenv nife_next none
if tftpboot ${kernel_addr_r} nife-vf2.img; then
setenv nife_next archive
fi
if test x${nife_next} = xarchive; then
setenv nife_next none
if tftpboot 0x90000000 nife-initial-ramdisk.img; then
setenv nife_archive_size ${filesize}
setenv nife_next boot
fi
fi
if test x${nife_next} = xboot; then
echo nife: payload came from net
setenv bootargs nife.progenitor=sha256:f74faa8146f007a699dea0e8fca0d3d6632168ad31cd4586a888ffaa059a56a1 nife.base=sha256:a84c37e091956552717150462472dfd060e0ccbb61916b68159fc4d609af8e5d
fdt addr ${fdtcontroladdr}
if fdt move ${fdtcontroladdr} 0x86000000 0x10000; then
setenv nife_next unedited
if fdt mknode /soc pcie@9c0000000; then
if fdt set /soc/pcie@9c0000000 status disabled; then
if fdt set /soc/pcie@9c0000000 compatible starfive,jh7110-pcie; then
if fdt set /soc/pcie@9c0000000 reg "<0x9 0xc0000000 0x0 0x1000000 0x0 0x2c000000 0x0 0x100000>"; then
if fdt set /soc/pcie@9c0000000 reg-names cfg apb; then
if fdt set /soc/pcie@9c0000000 linux,pci-domain "<0x1>"; then
if fdt set /soc/pcie@9c0000000 ranges "<0x82000000 0x0 0x38000000 0x0 0x38000000 0x0 0x8000000 0xc3000000 0x9 0x80000000 0x9 0x80000000 0x0 0x40000000>"; then
if fdt set /soc/pcie@9c0000000 perst-gpios "<0x0 0x1c 0x1>"; then
if fdt set /soc/pcie@9c0000000 status okay; then
setenv nife_next edited
fi
fi
fi
fi
fi
fi
fi
fi
fi
echo nife: bench tree ${nife_next}
fdt print /soc/pcie@9c0000000
booti ${kernel_addr_r} 0x90000000:${nife_archive_size} 0x86000000
fi
fi
echo nife: the network did not deliver the kernel and its archive
