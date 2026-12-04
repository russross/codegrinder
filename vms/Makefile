.DEFAULT_GOAL := all

# Source overlays and preparation scripts execute inside the shared build tree.
# Stage once and share one dependency graph even when both images are named.
all c riscv: images

VM_GOALS := $(filter all c riscv,$(MAKECMDGOALS))
images:
	python3 ../scripts/stage-sources.py . ../build/vms
	$(MAKE) -C ../build/vms -f build.mk $(or $(VM_GOALS),all)

mostlyclean:
	python3 ../client/scripts/prune.py --vm-only
	rm -rf ../build/vms

clean:
	rm -rf ../build/vms ../dist/vms

.PHONY: all c riscv images mostlyclean clean
