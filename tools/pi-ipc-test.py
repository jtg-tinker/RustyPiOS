import socket,time,sys
s=socket.socket(socket.AF_UNIX); s.connect("/run/user/1000/rros-wayland-1.sock"); s.settimeout(1)
def snap():
    time.sleep(0.6); data=b""
    try:
        while True: data+=s.recv(4096)
    except socket.timeout: pass
    return data.decode().strip().split("E\n")[-1] if data else "(no change)"
print("initial:", snap().replace("\n"," | "))
s.sendall(b"toggle 3\n"); print("after toggle 3 (minimize focused mousepad):", snap().replace("\n"," | "))
s.sendall(b"toggle 1\n"); print("toggle 1 = panel, must be ignored:", snap().replace("\n"," | "))
s.sendall(b"toggle 3\n"); print("toggle 3 again (restore mousepad):", snap().replace("\n"," | "))
