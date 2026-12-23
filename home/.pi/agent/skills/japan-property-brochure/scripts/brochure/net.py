"""Download files politely: one host at a time, robots.txt first, under an honest name.

Used for a listing's photos and for map tiles. Listing pages themselves are
read in a browser, not here.
"""

from __future__ import annotations

import ipaddress
import socket
import ssl
import time
import urllib.error
import urllib.request
from typing import Dict, Optional, Tuple
from urllib.parse import urlsplit

import robots

USER_AGENT = "jpx-brochure/1.0 (personal use; one listing at a time)"
MAX_BYTES = 40 * 1024 * 1024
_NON_PUBLIC_SUFFIXES = (".localhost", ".local", ".internal", ".ts.net", ".home.arpa")


class Disallowed(Exception):
    """robots.txt forbids the URL, or the host's robots.txt could not be read."""


class FetchFailed(Exception):
    """The server did not return the file."""


def _is_public_ip(raw: str) -> bool:
    try:
        ip = ipaddress.ip_address(raw.split("%", 1)[0])
    except ValueError:
        return False
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped is not None:
        ip = ip.ipv4_mapped
    return ip.is_global


def validate_public_http_url(url: str) -> Tuple[str, str]:
    """Verify `url` is http(s) on a public host/IP; return `(scheme, netloc)`."""
    if not isinstance(url, str) or any(ch.isspace() or ord(ch) < 0x20 for ch in url):
        raise Disallowed("refusing malformed URL %r" % (url,))
    parts = urlsplit(url)
    host = (parts.hostname or "").rstrip(".").lower()
    if parts.scheme not in ("http", "https") or not parts.netloc or not host:
        raise Disallowed("refusing non-HTTP URL %s" % url)
    if host == "localhost" or host.endswith(_NON_PUBLIC_SUFFIXES):
        raise Disallowed("refusing local or private host %s" % host)
    try:
        ipaddress.ip_address(host)
    except ValueError:
        try:
            port = parts.port or (443 if parts.scheme == "https" else 80)
        except ValueError as error:
            raise Disallowed("refusing invalid port in %s" % url) from error
        try:
            infos = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        except OSError as error:
            raise FetchFailed("%s: %s" % (url, error)) from error
        if not infos or not all(_is_public_ip(info[4][0]) for info in infos):
            raise Disallowed("refusing non-public address for %s" % host)
    else:
        if not _is_public_ip(host):
            raise Disallowed("refusing non-public IP %s" % host)
    return parts.scheme, parts.netloc


def robots_state(status: int, body: str) -> Tuple[str, Optional[str]]:
    """What a host's robots.txt response means: ("open", None), ("rules", text) or ("closed", reason).

    No robots.txt (404, 410) permits everything. Any other failure closes the
    host: a 403 or 5xx on robots.txt is the site declining automated visitors.
    """
    if status in (404, 410):
        return "open", None
    if status == 200:
        return "rules", body
    return "closed", "robots.txt returned HTTP %d" % status


class _SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    def __init__(self, fetcher: "Fetcher") -> None:
        super().__init__()
        self._fetcher = fetcher

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        validate_public_http_url(newurl)
        if not self._fetcher._in_robots:
            self._fetcher.check(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


class Fetcher:
    def __init__(self, delay_seconds: float = 1.0) -> None:
        self.delay_seconds = delay_seconds
        self._rules: Dict[str, Tuple[str, Optional[str]]] = {}
        self._last: Dict[str, float] = {}
        self._in_robots = False
        # Build an explicit opener without FileHandler/FTPHandler/DataHandler,
        # and reuse one TLS context across the run.
        opener = urllib.request.OpenerDirector()
        for handler in (
            urllib.request.HTTPHandler(),
            urllib.request.HTTPSHandler(context=ssl.create_default_context()),
            _SafeRedirectHandler(self),
            urllib.request.HTTPErrorProcessor(),
            urllib.request.HTTPDefaultErrorHandler(),
        ):
            opener.add_handler(handler)
        self._opener = opener

    def _wait(self, host: str) -> None:
        elapsed = time.monotonic() - self._last.get(host, 0.0)
        if elapsed < self.delay_seconds:
            time.sleep(self.delay_seconds - elapsed)
        self._last[host] = time.monotonic()

    def _request(self, url: str, referer: Optional[str]) -> Tuple[int, str, bytes]:
        _scheme, netloc = validate_public_http_url(url)
        headers = {"User-Agent": USER_AGENT, "Accept": "*/*"}
        if referer:
            headers["Referer"] = referer
        self._wait(netloc)
        request = urllib.request.Request(url, headers=headers)
        try:
            with self._opener.open(request, timeout=30) as response:
                body = response.read(MAX_BYTES + 1)
                if len(body) > MAX_BYTES:
                    raise FetchFailed("%s is larger than %d MB" % (url, MAX_BYTES // 1024 // 1024))
                return response.status, response.headers.get("Content-Type", ""), body
        except urllib.error.HTTPError as error:
            return error.code, error.headers.get("Content-Type", "") if error.headers else "", b""
        except (urllib.error.URLError, TimeoutError, OSError) as error:
            raise FetchFailed("%s: %s" % (url, error)) from error

    def _robots(self, url: str) -> Tuple[str, Optional[str]]:
        scheme, netloc = validate_public_http_url(url)
        origin = "%s://%s" % (scheme, netloc)
        if origin not in self._rules:
            self._in_robots = True
            try:
                status, _kind, body = self._request(origin + "/robots.txt", None)
            except (Disallowed, FetchFailed) as error:
                self._rules[origin] = ("closed", str(error))
            else:
                self._rules[origin] = robots_state(status, body.decode("utf-8", errors="replace"))
            finally:
                self._in_robots = False
        return self._rules[origin]

    def check(self, url: str) -> None:
        """Raise Disallowed unless robots.txt permits fetching `url`."""
        state, detail = self._robots(url)
        if state == "closed":
            raise Disallowed("%s: %s" % (urlsplit(url).netloc, detail))
        if state == "rules" and not robots.allowed(detail, url):
            raise Disallowed("robots.txt disallows %s" % url)

    def get(self, url: str, referer: Optional[str] = None) -> Tuple[str, bytes]:
        """(content type, body) of `url`. Raises Disallowed or FetchFailed."""
        self.check(url)
        status, kind, body = self._request(url, referer)
        if status != 200:
            raise FetchFailed("%s returned HTTP %d" % (url, status))
        return kind, body
