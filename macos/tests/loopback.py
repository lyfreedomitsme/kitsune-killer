"""Loopback-only test server with one ephemeral authorized key. No elevated calls."""
import asyncio, json, os, sys, tempfile, threading, time, subprocess, base64, socket, http.client
from pathlib import Path
import asyncssh


def temporary_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1',0))
        return s.getsockname()[1]

def test_profile():
    return dict(server='127.0.0.1:18443',sni='test.invalid',**{field:base64.b64encode(os.urandom(32)).decode()
        for field in ('private_key','server_key','admission_key')})

async def run(root):
    key=asyncssh.generate_private_key('ssh-ed25519')
    server_key=asyncssh.generate_private_key('ssh-ed25519')
    key.write_private_key(root/'tunnel_rsa')
    sessions=set()
    async def echo(r,w):
        data=await r.read(64)
        if data==b"cut":
            for session in list(sessions):session.abort()
            w.close()
            return
        w.write(data);await w.drain();await r.read();w.close()
    dst=await asyncio.start_server(echo,'127.0.0.1',0)
    remote=dst.sockets[0].getsockname()[1]
    authorized=[key.convert_to_public()]
    admins=[authorized[0]]
    async def mock_setup(process):
        if process.command in ("true","id -u | grep -qx 0 || sudo -n true"):
            process.exit(0)
            return
        script=await process.stdin.read()
        assert process.command=="bash -se"
        assert script.startswith("sudo -n bash -se")
        if "grep -qxF 'ssh-ed25519 " in script:
            admins.append(asyncssh.import_public_key("ssh-ed25519 "+script.split("grep -qxF 'ssh-ed25519 ")[1].split("'")[0]))
        authorized.append(asyncssh.import_public_key(script.split("PUBKEY='")[1].split("'")[0]))
        process.stdout.write("Kitsune Killer: сервер готов\n")
        process.exit(0)
    class TestServer(asyncssh.SSHServer):
        def connection_made(self,conn):
            self.conn=conn
            sessions.add(conn)
            if (root/"offline").exists():conn.abort()
        def connection_lost(self,exc):sessions.discard(self.conn)
        def begin_auth(self,username):return True
        def public_key_auth_supported(self):return True
        def validate_public_key(self,username,public):return (username=='tunnel' and public in authorized) or (username=='admin' and public in admins)
        def connection_requested(self,host,port,*a):return host=='127.0.0.1' and port==remote
    ssh=await asyncssh.create_server(TestServer,'127.0.0.1',0,process_factory=mock_setup,server_host_keys=[server_key])
    try:await asyncio.to_thread(tests,root,ssh.get_port(),remote,server_key)
    finally:
        ssh.close();await ssh.wait_closed()
        dst.close();await dst.wait_closed()

def tests(root,port,remote,server_key):
    def save(name,data):
        if isinstance(data,dict):data=json.dumps(data)
        (root/name).write_text(data)
        return str(root/name)
    cfg={'profile':save('client.json',test_profile()), 'conf':save('VPN.conf',
        f'\ufeffHost relay\r\n User tunnel\r\n HostName 127.0.0.1\r\n Port {port}\r\n IdentityFile "C:\\User Files\\tunnel_rsa"\r\n UserKnownHostsFile known_hosts\r\n LocalForward 127.0.0.1:18443 127.0.0.1:{remote}\r\n')}
    save('known_hosts',f'[127.0.0.1]:{port} '+server_key.export_public_key().decode())
    save(f'known-127.0.0.1-{port}',(root/'known_hosts').read_text())
    local=temporary_port();pac=temporary_port()
    cfg={'proxy':save('config.json',dict(Host='127.0.0.1',SshPort=port,LocalPort=local,RemotePort=remote,PacPort=pac,Domains=['example.invalid'])),
         'pkey':str(root/'tunnel_rsa'),'pin':save('known_hosts.json',{f'127.0.0.1:{port}':server_key.get_fingerprint()})}

    result=subprocess.run(["cargo","test","--release","--locked","offline_loopback","--","--ignored","--nocapture"],env=dict(os.environ, KK_FIXTURE=str(root),KK_TEST_ENGINE=str(Path(sys.argv[1]).resolve())),timeout=180)
    result.check_returncode()
if __name__=="__main__":
    with tempfile.TemporaryDirectory(prefix="test kk ") as tmp:asyncio.run(run(Path(tmp)))
