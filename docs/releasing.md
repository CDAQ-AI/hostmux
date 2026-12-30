# Making a release

This page is for whoever keeps the project's signing key. Nobody else can make a release, and nothing in CI can.

## What a release is

| File | What it is |
| --- | --- |
| `hostmux-<version>-x86_64-unknown-linux-musl` | The program. It is static, so it runs on every Linux on x86_64 |
| `install.sh` | The installer, with the public keys inside |
| `SHA256SUMS` | The list of both, which begins with `# hostmux release 1` and `# version <version>` |
| `SHA256SUMS.sig` | The signature of that list: ECDSA on the curve P-256, over SHA-256 |

The signature is over the list alone, and the list has the version and the checksums. So a program, an older list or something else that the key signed cannot pass for another release. Whoever fetches one checks the signature, then the first two lines, then the checksum.

`make release` builds the first three into `target/dist`. The features of a released program are in one line of the `Makefile`, `RELEASE`. It is built from `vendor/`, `Cargo.lock` and the Rust version in `rust-toolchain.toml`, and says nothing of where it was built. Two builds of one commit with the same C compiler give the same bytes. Another version of the compiler can give others, because a part of the cryptography library is written in C.

## The key, once

Make it on a computer that you trust, and keep it off every machine that builds or runs hostmux:

```sh
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -aes-256-cbc -out hostmux-release.key
openssl pkey -in hostmux-release.key -pubout
```

The first asks for a passphrase. Keep a copy of the file somewhere else. If it is lost, no installed hostmux takes another release, and every host has to install again by hand.

Put the public key that the second prints into `packaging/release-keys.pem`, and into `install.sh` between the quotation marks of `keys=''`, from `-----BEGIN` to the end of `END PUBLIC KEY-----`. A test holds the two together, and another one that each block is a P-256 key that can be used. One bad block makes hostmux and `install.sh` refuse every release. Never commit the private one.

**To change it,** put the new public key into `packaging/release-keys.pem` before the old one, and the same two blocks into `install.sh`. Both take a list that either key signed. Sign that release with the old key, and say in its notes that older versions have to go through it. Sign the next ones with the new key, and take the old one out of both files in a later release. If the old key was stolen, do not do this: take it out at once, say so in the notes and in a security advisory, and have every host install again.

## Each release

1. **By pull request:** set `version` in `Cargo.toml`, run `make vendor` so that `Cargo.lock` follows, and give `CHANGELOG.md` a part `## [<version>] - <year-month-day>`. Merge it.
2. **Tag the commit on `main`,** and push the tag:

   ```sh
   git switch main && git pull --ff-only
   git tag -a v0.1.0 -m "hostmux 0.1.0"
   make release-check TAG=v0.1.0
   git push origin v0.1.0
   ```

   The check looks that the tag, the version and the changelog agree, and that the commit is on `main`.
3. **The workflow `Release`** makes the same check, builds the files and keeps them for 14 days as `unsigned-release`. It signs and publishes nothing. Fetch them from its run.
4. **Build it yourself** from the tag on Linux, with the Ubuntu version that the workflow's run names, and compare. The key signs only what two machines made alike:

   ```sh
   git checkout v0.1.0
   rustup target add x86_64-unknown-linux-musl
   make release
   cmp target/dist/SHA256SUMS <the fetched one>
   ```

5. **Sign the list,** where the key is, and check it as a host will:

   ```sh
   openssl dgst -sha256 -sign hostmux-release.key -out SHA256SUMS.sig SHA256SUMS
   openssl pkey -in hostmux-release.key -pubout -out key.pem
   openssl dgst -sha256 -verify key.pem -signature SHA256SUMS.sig SHA256SUMS
   sha256sum --check SHA256SUMS
   ```

6. **Publish** a release of that tag on GitHub, with the four files under exactly these names and the changelog's part as its text. Upload all four to a draft first, because a host can ask for them as soon as it is public. Mark one that is only tried out as a pre-release: `hostmux upgrade` then finds it only with `--to`.
7. **Try it** on a machine without renters: `install.sh` on a fresh one, and `hostmux upgrade` from the release before.

If a release is bad, publish a newer one. Do not replace the files of one that is public, and never sign two different programs for one version.

## Trying the build without a release

`make release` needs no tag and sends nothing. The workflow runs only for a tag. To see that two builds agree, run it in two copies of the repository in different directories, and compare their `SHA256SUMS`.
