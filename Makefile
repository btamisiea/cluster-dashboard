# Build helpers for the cluster dashboard.
#
#   make dist       build the WASM front-end into ui/dist
#   make gateway    build the release gateway binary
#   make container  build the container image (needs docker/podman)
#   make appliance  build a qcow2 appliance (needs root + debootstrap)
#   make iso        build a live ISO (needs root + live-build)
#
# Nothing here hardcodes a site: the packaged images start unconfigured and
# serve the setup wizard.

TRUNK ?= trunk
CARGO ?= cargo
IMAGE ?= cluster-dashboard:latest
OUT_QCOW2 ?= deploy/appliance/cluster-dashboard.qcow2

.PHONY: dist gateway container appliance iso check

dist:
	cd ui && $(TRUNK) build --release

gateway:
	$(CARGO) build --release --bin pve-gateway

container:
	docker build -f deploy/container/Dockerfile -t $(IMAGE) .

appliance: gateway dist
	sudo BINARY=target/release/pve-gateway DIST=ui/dist \
	     deploy/appliance/build-appliance.sh $(OUT_QCOW2)

iso: gateway dist
	sudo BINARY=target/release/pve-gateway DIST=ui/dist deploy/iso/build-iso.sh

check:
	sh -n deploy/container/entrypoint.sh
	sh -n deploy/common/console-setup.sh
	sh -n deploy/common/network-apply.sh
	sh -n deploy/common/cluster-bootstrap.sh
	bash -n deploy/appliance/build-appliance.sh
	bash -n deploy/iso/build-iso.sh
	@echo "shell syntax ok"
