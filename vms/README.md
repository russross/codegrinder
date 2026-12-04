VM image preparation
====================

Run `make vms` (also `make vm` or `make -C vms`) to prepare and publish both images and generate the client asset manifest. Run `make -C vms c` or `make -C vms riscv` to prepare and publish only that VM. Both images use the local RISC-V Stepper build, which Make refreshes before checking whether an image needs rebuilding. Build requirements and deployment rules are documented in [client/BUILD.md](../client/BUILD.md).

`guest/` supplies common boot, account, timezone, and workspace setup. `c/` and `riscv/` supply image-specific overlays. The three `.version` files pin the shared Alpine minirootfs, Riscbox runtime and preparation payloads, and Risclet executable. The Alpine archive digest is recorded in `build.mk`.

Sources are synchronized into `build/vms/`; preparation executes there. Original downloads and the extracted Riscbox release are cached under `build/downloads/`. Image staging, preparation logs, ext4 images, split manifests, and output inventories stay under `build/vms/build/`. Published configurations, drive directories, and runtime directories live only under `dist/vms/`.

Preparation runs QEMU without terminal input or a monitor, with serial output written to `build/vms/build/NAME-image-setup.log`. Ctrl-C interrupts the build. Each guest has a 300-second deadline followed by a five-second forced-kill grace period. Failed or interrupted builds remove temporary rootfs and output directories and the partial ext4 image; the previous complete image remains available.

`mostlyclean` removes VM intermediates and deployed VM assets outside the current client publication inventory. `clean` removes every deployed VM asset. Downloads remain reusable, and deleting all of `build/` is safe.
