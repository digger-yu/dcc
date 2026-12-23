# Helper included via MAKEFILES= to build a goal that lives in
# arch/x86/boot/Makefile, without walking the whole vmlinux dependency
# chain (the allmodconfig build tree already has vmlinux built).
#
# Usage:
#   MAKEFILES=/root/dcc/scripts/kernel/boot_only.mk \
#     make -C /root/linux-7.1 O=/root/build-7.1-all ARCH=x86_64 \
#       CC=... HOSTCC=... zzboot
#
# $(build) is defined by scripts/Kbuild.include and expanded lazily here,
# so this file can be loaded before the main Makefile.
PHONY += zzboot
zzboot:
	$(Q)$(MAKE) $(build)=arch/x86/boot arch/x86/boot/bzImage
