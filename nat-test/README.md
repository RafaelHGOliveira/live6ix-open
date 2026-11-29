# nat-test

Throwaway one-click check of a home connection, for the ticket "Measure NAT, CGNAT, IPv6 and UPnP on a few friends' connections" (#9). It lives only on the branch `measure/nat-test`, is never merged and is not published anywhere outside this repo. Delete the branch once the results are on the ticket.

`nat-test.exe` (Windows x64, about 8 MB, unsigned) is one file. Double-clicking it:

1. Opens a small black window, which must stay open, and opens a local page in the browser (`http://127.0.0.1:<port>/`, nothing leaves the PC except the checks below).
2. Asks three public STUN servers (Google, Cloudflare) for the public IPv4 and IPv6 and compares the ports (NAT mapping behavior).
3. Asks the router over UPnP IGD (WAN address, a test port mapping, IPv6 firewall and pinhole), NAT-PMP and PCP, and compares the router's WAN address with the public one: public IPv4, CGNAT (100.64.0.0/10 or a different address) or double NAT.
4. Listens on one TCP port (mapped through UPnP and an IPv6 pinhole when the router allows) and prints an **inbound code**, so Rafael's copy can probe whether the internet reaches this PC.
5. In the browser: gathers WebRTC candidates (NAT behavior as the browser sees it), and runs a real WebRTC connection with Rafael by exchanging two codes, sending 4 MB each way to measure the speed and showing the path used (host or srflx, IPv4 or IPv6).
6. Builds a report with masked IPs to copy and send. The mappings are removed when the window closes, and the program quits by itself after 45 minutes.

Build (done on Linux, cross-compiled, standard library only): `GOOS=windows GOARCH=amd64 CGO_ENABLED=0 go build -trimpath -ldflags='-s -w' -o nat-test.exe .` with Go 1.27. The committed `nat-test.exe` was built that way; its SHA-256 is in `nat-test.exe.sha256`.

## For Rafael

1. Download `nat-test.exe` from this branch (`gh api repos/RafaelHGOliveira/live6ix-local/contents/nat-test/nat-test.exe?ref=measure/nat-test -H "Accept: application/vnd.github.raw" > nat-test.exe`, or the GitHub web page) and check the SHA-256.
2. Zip it (`nat-test.zip`) so chat apps accept it, and send it with the message below (English or Portuguese).
3. For each friend, on a voice call, with your own `nat-test.exe` open at the same time:
   - In your page, open "Rafael: começar o teste / start the test", click **Gerar código / make code** and send the code (starts with `NO1-`) to the friend.
   - The friend pastes it, clicks **Gerar resposta / make answer** and sends you their code (starts with `NA1-`). Paste it into "Cole a resposta do amigo" and click **Conectar / connect**. Both pages show CONNECTED or FAILED, the path and the speed.
   - Paste the friend's inbound code (the last line of their report, starts with `NT1-`) into "Testar o código de entrada do amigo" and click **Testar / probe**: REACHABLE or not, per IPv4 and IPv6. Your own report then carries that line.
   - The friend copies their report and sends it to you; copy yours too.
4. Paste both reports into the ticket "Measure NAT, CGNAT, IPv6 and UPnP on a few friends' connections" (#9), one comment per connection, **without the inbound code line** (it holds unmasked IPs).
5. Mix to cover: at least one big-ISP fiber, one regional-ISP fiber and one mobile line (your own PC tethered to your phone's 4G/5G counts; then pair it with a friend's fiber).

## Message to send (Português)

> Oi! Estou testando se dá para fazer live direto do PC de casa, sem servidor. Leva uns 10 minutos, comigo em call.
>
> 1. Baixe o `nat-test.zip`, extraia e dê dois cliques em `nat-test.exe`.
> 2. Se o Windows disser "O Windows protegeu o computador", clique em **Mais informações** e depois em **Executar assim mesmo** (o programa não é assinado; é um teste descartável meu).
> 3. Se o Firewall do Windows perguntar, clique em **Permitir** (marque redes privadas e públicas se aparecerem as duas opções). Isso faz parte do teste.
> 4. Vai abrir uma janela preta (deixe aberta) e uma página no navegador. Preencha o provedor, o tipo de conexão e, se quiser, o upload do speedtest.net.
> 5. Quando eu mandar um código começando com `NO1-`, cole no campo do item 4 da página, clique em **Gerar resposta** e me mande o código que aparece (começa com `NA1-`).
> 6. No fim, clique em **Copiar relatório** e me mande o texto. Deixe a janela preta aberta até eu dizer que acabou; depois é só fechar.
>
> O programa só conversa com servidores STUN públicos (Google, Cloudflare), com o seu roteador e comigo. Ele não instala nada e fecha sozinho em 45 minutos.

## Message to send (English)

> Hi! I'm testing whether a live stream can go straight from a home PC with no server. It takes about 10 minutes, on a call with me.
>
> 1. Download `nat-test.zip`, extract it and double-click `nat-test.exe`.
> 2. If Windows says "Windows protected your PC", click **More info**, then **Run anyway** (the program is unsigned; it's a throwaway test of mine).
> 3. If Windows Firewall asks, click **Allow** (tick private and public networks if both appear). That is part of the test.
> 4. A black window opens (leave it open) and a page opens in your browser. Fill in your ISP, the connection type and, if you like, your upload speed from speedtest.net.
> 5. When I send you a code starting with `NO1-`, paste it into section 4 of the page, click **Make answer** and send me the code that appears (it starts with `NA1-`).
> 6. At the end, click **Copy report** and send me the text. Keep the black window open until I say we're done, then just close it.
>
> The program only talks to public STUN servers (Google, Cloudflare), your router and me. It installs nothing and quits by itself after 45 minutes.

## What each friend sends back

- The two codes during the call: the `NA1-...` answer code (and nothing else is needed from them for the pair test).
- The copied report (starts with `== nat-test report`): ISP, type, own router, upload, the program's verdicts (IPv4 public / CGNAT / double NAT, NAT mapping, UPnP, NAT-PMP, PCP, IPv6), the browser's NAT check, the connection test result, and the inbound code line for Rafael only.
- Optionally `nat-test-report.json`, written next to the exe (full detail, unmasked IPs: for Rafael only, never pasted on the ticket).

## Not covered

- It can't tell CGNAT for sure when the router answers neither UPnP nor NAT-PMP; the report says "CGNAT UNKNOWN" then, and the inbound probe is the tiebreaker.
- The inbound probe is TCP. A UDP-only block on the ISP side would not show here; the WebRTC pair test covers UDP.
- Mobile browsers aren't tested; the page is meant for a Windows PC.
