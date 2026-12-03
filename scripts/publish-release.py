"""Publish the two verified tag builds and atomically advance the COS update feed."""

import hashlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from urllib.request import Request, urlopen

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from qcloud_cos import CosConfig, CosS3Client
from qcloud_cos.cos_exception import CosServiceError


MANIFEST_LIMIT = 64 * 1024
PACKAGE_LIMIT = 512 * 1024 * 1024
BUCKET = "refdesk-releases-1302963336"
REGION = "ap-guangzhou"
ORIGIN = f"https://{BUCKET}.cos.{REGION}.myqcloud.com"
PLATFORMS = {
    "windows_x64": ("windows", "windows-x64.exe", "application/octet-stream"),
    "macos_arm64": ("macos", "macos-arm64.zip", "application/zip"),
}
VERSION_PATTERN = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"


def version_parts(version):
    match = re.fullmatch(VERSION_PATTERN, version)
    if not match:
        raise ValueError(f"发布版本必须是稳定版本号，实际为 {version!r}")
    parts = tuple(map(int, match.groups()))
    if any(part >= 2**64 for part in parts):
        raise ValueError(f"发布版本超出有效范围，实际为 {version!r}")
    return parts


def json_bytes(data):
    return json.dumps(data, separators=(",", ":"), ensure_ascii=True).encode("utf-8")


def make_manifest(version, packages, key):
    payload = json_bytes({
        "schema": 1,
        "version": version,
        **{
            name: {"size": package["size"], "sha256": package["sha256"]}
            for name, package in packages.items()
        },
    })
    return json_bytes({"payload": payload.decode(), "signature": key.sign(payload).hex()})


def read_manifest_version(raw, key):
    if len(raw) > MANIFEST_LIMIT:
        raise ValueError("已发布的更新清单过大")
    envelope = json.loads(raw)
    payload = envelope["payload"].encode("utf-8")
    key.verify(bytes.fromhex(envelope["signature"]), payload)
    manifest = json.loads(payload)
    if manifest["schema"] != 1:
        raise ValueError("已发布的更新清单格式未知")
    return version_parts(manifest["version"])


def file_hash(path):
    with path.open("rb") as source:
        digest = hashlib.sha256()
        for chunk in iter(lambda: source.read(256 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def collect_packages(directory, version):
    packages = {}
    checksums = {}
    for name, (subdir, suffix, mime) in PLATFORMS.items():
        path = directory / subdir / f"refdesk-{version}-{suffix}"
        size = path.stat().st_size
        if not 1 <= size <= PACKAGE_LIMIT:
            raise ValueError(f"{path.name} 超出更新包大小限制")
        checksum = path.with_suffix(path.suffix + ".sha256")
        sha = file_hash(path)
        if checksum.read_text(encoding="ascii").strip() != f"{sha}  {path.name}":
            raise ValueError(f"{path.name} 与 SHA-256 校验文件不一致")
        packages[name] = {
            "path": path,
            "size": size,
            "sha256": sha,
            "key": f"releases/v{version}/{sha}/{path.name}",
            "mime": mime,
        }
        checksums[checksum] = file_hash(checksum)
    return packages, checksums


def published_version(cos, public_key):
    try:
        response = cos.get_object(Bucket=BUCKET, Key="latest.json")
    except CosServiceError as error:
        if error.get_error_code() == "NoSuchKey":
            return None
        raise
    with response["Body"].get_raw_stream() as source:
        data = source.read(MANIFEST_LIMIT + 1)
    return read_manifest_version(data, public_key)


def public_download(key):
    request = Request(f"{ORIGIN}/{key}", headers={"Cache-Control": "no-cache"})
    return urlopen(request, timeout=60)


def upload_package(cos, package):
    target = {"Bucket": BUCKET, "Key": package["key"]}
    upload = cos.create_multipart_upload(
        **target, ACL="public-read", ContentType=package["mime"],
        CacheControl="public, max-age=31536000, immutable",
    )
    target["UploadId"] = upload["UploadId"]
    part_size = 1024 * 1024

    def send_part(number):
        with package["path"].open("rb") as source:
            source.seek((number - 1) * part_size)
            data = source.read(part_size)
        for attempt in range(3):
            try:
                result = cos.upload_part(**target, PartNumber=number, Body=data, EnableMD5=True)
                return {"PartNumber": number, "ETag": result["ETag"]}
            except CosServiceError as error:
                if error.get_error_code() != "UserNetworkTooSlow" or attempt == 2:
                    raise
                time.sleep(2 ** attempt)

    try:
        count = (package["size"] + part_size - 1) // part_size
        with ThreadPoolExecutor(max_workers=4) as workers:
            parts = list(workers.map(send_part, range(1, count + 1)))
        cos.complete_multipart_upload(**target, MultipartUpload={"Part": parts}, ForbidOverwrite="true")
    except Exception:
        try:
            cos.abort_multipart_upload(**target)
        except Exception as cleanup_error:
            print(f"COS 分块上传清理失败：{cleanup_error}", file=sys.stderr)
        raise


def publish_package(cos, package):
    try:
        upload_package(cos, package)
    except CosServiceError as error:
        if error.get_error_code() != "FileAlreadyExists":
            raise
    with public_download(package["key"]) as source:
        digest = hashlib.sha256()
        remaining = package["size"]
        while remaining:
            chunk = source.read(min(256 * 1024, remaining))
            if not chunk:
                break
            digest.update(chunk)
            remaining -= len(chunk)
        if remaining or source.read(1) or digest.hexdigest() != package["sha256"]:
            raise ValueError(f"COS 匿名下载校验失败，文件为 {package['path'].name}")


def github_release(tag, version, files):
    repository = os.environ["GITHUB_REPOSITORY"]
    route = f"repos/{repository}/releases/tags/{tag}"
    found = subprocess.run(["gh", "api", route], capture_output=True, text=True)
    if found.returncode:
        if "(HTTP 404)" not in found.stderr:
            raise RuntimeError(found.stderr.strip() or "无法查询 GitHub Release")
        subprocess.run(
            ["gh", "release", "create", tag, "--repo", repository, "--verify-tag", "--draft",
             "--title", f"Refdesk {version}", "--generate-notes", *files],
            check=True,
        )
    else:
        release = json.loads(found.stdout)
        if release["prerelease"]:
            raise ValueError(f"GitHub 的 {tag} 已标记为预发布")
        existing = {asset["name"]: asset.get("digest") for asset in release["assets"]}
        changed = [
            path for path, sha in files.items() if existing.get(path.name) != f"sha256:{sha}"
        ]
        if not release["draft"]:
            if changed:
                raise ValueError(f"已公开的 GitHub Release {tag} 产物不同，请使用新版本号")
            return
        if changed:
            subprocess.run(
                ["gh", "release", "upload", tag, "--repo", repository, "--clobber", *changed],
                check=True,
            )
    subprocess.run(
        ["gh", "release", "edit", tag, "--repo", repository, "--draft=false", "--latest"],
        check=True,
    )


def publish(tag, directory):
    if not tag.startswith("v"):
        raise ValueError("发布标签需要 v 前缀")
    version = tag[1:]
    parts = version_parts(version)
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(os.environ["REFDESK_UPDATE_SIGNING_KEY"]))
    public = key.public_key()
    if public.public_bytes_raw().hex() != os.environ["REFDESK_UPDATE_PUBLIC_KEY"].lower():
        raise ValueError("更新签名私钥和客户端内置公钥不匹配")
    cos = CosS3Client(CosConfig(
        Region=REGION,
        SecretId=os.environ["REFDESK_COS_SECRET_ID"],
        SecretKey=os.environ["REFDESK_COS_SECRET_KEY"],
        Scheme="https",
    ))
    current = published_version(cos, public)
    if current is not None and current >= parts:
        print(f"COS 已发布同版或更新的版本，跳过 {tag}")
        return

    packages, checksums = collect_packages(directory, version)
    for package in packages.values():
        publish_package(cos, package)

    github_release(tag, version, {
        **{package["path"]: package["sha256"] for package in packages.values()},
        **checksums,
    })
    manifest = make_manifest(version, packages, key)
    cos.put_object(
        Bucket=BUCKET,
        Key="latest.json",
        Body=manifest,
        ACL="public-read",
        ContentType="application/json; charset=utf-8",
        CacheControl="no-cache, max-age=0, must-revalidate",
    )
    with public_download("latest.json") as source:
        if source.read(MANIFEST_LIMIT + 1) != manifest:
            raise ValueError("COS 匿名读取的更新清单与本次发布不匹配")
    print(f"Refdesk {tag} 已发布到 GitHub 和 COS")


if __name__ == "__main__":
    publish(sys.argv[1], Path(sys.argv[2]))
