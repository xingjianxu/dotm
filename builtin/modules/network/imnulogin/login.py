# dotm prepends validate.py to this client when generating the installed script.
from contextlib import contextmanager
import http.client
import os
import signal
import socket
from urllib.parse import urlencode


TEMPORARY_FAILURE = 75
LOGIN_REJECTED = 77
MAX_RESPONSE_BYTES = 256 * 1024
PORTAL_TYPE = "wireless-v2-plain"
SUCCESS_CODE = 1200


class PortalError(Exception):
    pass


class LoginRejected(Exception):
    pass


def timed_out(_signum, _frame):
    raise TimeoutError


@contextmanager
def deadline(seconds):
    # Bound the whole operation, including a response sent in small chunks.
    previous = signal.signal(signal.SIGALRM, timed_out)
    signal.alarm(seconds)
    try:
        yield
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous)


def portal_route(endpoint, timeout):
    port = endpoint.port or 80
    with deadline(timeout):
        addresses = socket.getaddrinfo(endpoint.hostname, port, socket.AF_INET, socket.SOCK_DGRAM)
        for family, sock_type, protocol, _, remote in addresses:
            try:
                with socket.socket(family, sock_type, protocol) as route:
                    # A UDP connect selects the route without sending any packet.
                    route.connect(remote)
                    return remote[0], route.getsockname()[0]
            except TimeoutError:
                raise
            except OSError:
                continue
    raise OSError


def request_json(endpoint, address, path, timeout, *, headers=None, body=None):
    # Use the same resolved IPv4 address that was used to select the route.
    # HTTPConnection connects directly and does not follow redirects.
    connection = http.client.HTTPConnection(address, endpoint.port or 80, timeout=timeout)
    request_headers = {
        "Host": endpoint.netloc,
        "Accept": "application/json, text/plain, */*",
        "Accept-Language": "zh-CN,zh;q=0.9",
        "User-Agent": "imnulogin/1",
        **(headers or {}),
    }
    try:
        with deadline(timeout):
            connection.request("GET" if body is None else "POST", path, body, request_headers)
            with connection.getresponse() as response:
                if body is not None and response.status in (401, 403):
                    raise LoginRejected
                if not 200 <= response.status < 300:
                    raise PortalError
                if response.length is not None and response.length > MAX_RESPONSE_BYTES:
                    raise PortalError
                data = response.read(MAX_RESPONSE_BYTES + 1)
                if len(data) > MAX_RESPONSE_BYTES or response.length not in (None, 0):
                    raise PortalError
        result = parse_json(data.decode("utf-8"))
    except (OSError, http.client.HTTPException, ValueError, RecursionError):
        raise PortalError from None
    finally:
        connection.close()
    if not isinstance(result, dict):
        raise PortalError
    return result


def initialization_token(endpoint, address, query, timeout):
    result = request_json(
        endpoint, address, "/api/loginForWebVue?" + urlencode(query), timeout,
    )
    try:
        token = result["data"]["authForm"]["wlanuserip"]
    except (KeyError, TypeError):
        raise PortalError from None
    if not field_text(token):
        raise PortalError
    return token


def submit_login(endpoint, address, query, token, site, credentials, timeout):
    username, password = credentials
    payload = {
        **site["form"],
        "wlanuserip": token,
        "username": username,
        "pwd": password,
        "t": PORTAL_TYPE,
        "snmpAgentIp": None,
        "serviceId": None,
        "validCode": None,
        "validCodeFlag": False,
        "iarmdst": None,
        "clientmac": None,
    }
    referer_query = {**query, "url": site["referer_url"]}
    headers = {
        "Authorization": site["authorization"],
        "Content-Type": "application/json",
        "Cookie": "failCounter=0",
        "Origin": site["origin"],
        "Referer": site["origin"] + "/portal/login?" + urlencode(referer_query),
    }
    result = request_json(
        endpoint, address, "/api/loginVue/do", timeout,
        headers=headers, body=json.dumps(payload).encode("utf-8"),
    )
    code = result.get("code")
    if type(code) is not int:
        raise PortalError
    if code != SUCCESS_CODE:
        raise LoginRejected


def report(message, status):
    print(f"imnulogin: {message}", file=sys.stdout if status == 0 else sys.stderr)
    return status


def main():
    args = sys.argv[1:]
    try:
        if len(args) != 2 or args[0] != "--timeout" or not re.fullmatch(r"[0-9]{1,3}", args[1]):
            raise ValueError
        timeout = int(args[1])
        if not 1 <= timeout <= 120:
            raise ValueError
        credential_dir = Path(os.environ["CREDENTIALS_DIRECTORY"])
        credentials = read_credentials(credential_dir / "credentials")
        site = read_site(credential_dir / "site.json")
    except (KeyError, OSError, ValueError, RecursionError):
        return report("invalid login configuration", CONFIG_ERROR)

    endpoint = urlsplit(site["origin"])
    try:
        address, local_ip = portal_route(endpoint, timeout)
    except OSError:
        return report("cannot determine an IPv4 route to the portal", TEMPORARY_FAILURE)
    query = {**site["query"], "wlanuserip": local_ip, "t": PORTAL_TYPE}

    try:
        token = initialization_token(endpoint, address, query, timeout)
    except PortalError:
        return report("portal initialization failed", TEMPORARY_FAILURE)
    try:
        submit_login(endpoint, address, query, token, site, credentials, timeout)
    except LoginRejected:
        return report("portal rejected login", LOGIN_REJECTED)
    except PortalError:
        return report("portal login request failed", TEMPORARY_FAILURE)
    return report("login successful", 0)


if __name__ == "__main__":
    sys.exit(main())
