include package.mk

.PHONY: package archive
package:
	@npm run build

archive:
	@set -eu; \
	mkdir -p '$(dir $(PWA_OUTPUT))'; \
	tmp=$$(mktemp '$(PWA_OUTPUT).XXXXXX'); \
	trap 'rm -f "$$tmp"' EXIT; \
	for asset in $(PWA_FILES); do \
		case "$$asset" in */*|.|..) echo "Invalid UI asset path: $$asset" >&2; exit 1;; esac; \
		if test ! -f "dist/site/$$asset" || test -L "dist/site/$$asset"; then \
			echo "UI asset must be a regular, non-symlink file: $$asset" >&2; exit 1; \
		fi; \
	done; \
	tar --format=ustar --blocking-factor=1 --mtime=@0 --owner=0 --group=0 --numeric-owner \
		--mode=0644 --no-recursion -cf "$$tmp" -C dist/site -- $(PWA_FILES); \
	size=$$(wc -c < "$$tmp"); \
	if [ "$$size" -gt $(PWA_LIMIT) ]; then \
		echo "UI bundle is $$size bytes; limit is $(PWA_LIMIT) bytes" >&2; exit 1; \
	fi; \
	mv "$$tmp" '$(PWA_OUTPUT)'; \
	echo "$(PWA_OUTPUT): $$size bytes"
