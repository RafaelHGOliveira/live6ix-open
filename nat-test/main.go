// nat-test: a throwaway one-click check of a home connection for live6ix-local
// (ticket "Measure NAT, CGNAT, IPv6 and UPnP on a few friends' connections").
// It finds the public IPv4 and the NAT mapping behavior with STUN, asks the
// router over UPnP IGD, NAT-PMP and PCP, opens a TCP listener (mapped through
// UPnP and an IPv6 pinhole when the router allows) so another tester can probe
// it, and serves a local page that adds the browser's WebRTC checks.
// Standard library only. Not product code: delete the branch when done.
package main

import (
	"bufio"
	"bytes"
	"crypto/rand"
	"embed"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
)

//go:embed page.html
var pageFS embed.FS

const toolVersion = "nat-test 0.1"
const runFor = 45 * time.Minute

var stunServers = []string{"stun.l.google.com:19302", "stun1.l.google.com:19302", "stun.cloudflare.com:3478"}

type StunResult struct {
	Server string `json:"server"`
	Mapped string `json:"mapped,omitempty"`
	Error  string `json:"error,omitempty"`
}

type UPnPResult struct {
	Found         bool   `json:"found"`
	Device        string `json:"device,omitempty"`
	Service       string `json:"service,omitempty"`
	ExternalIP    string `json:"external_ip,omitempty"`
	MappingAdded  bool   `json:"mapping_added"`
	MappingNote   string `json:"mapping_note,omitempty"`
	IPv6Firewall  string `json:"ipv6_firewall,omitempty"`
	PinholeAdded  bool   `json:"pinhole_added"`
	Error         string `json:"error,omitempty"`
	controlURL    string
	serviceType   string
	v6ControlURL  string
	v6ServiceType string
	pinholeID     string
}

type PMPResult struct {
	Answered   bool   `json:"answered"`
	ExternalIP string `json:"external_ip,omitempty"`
	Note       string `json:"note,omitempty"`
}

type PCPResult struct {
	Answered bool   `json:"answered"`
	Note     string `json:"note,omitempty"`
}

type Report struct {
	Tool        string       `json:"tool"`
	Time        string       `json:"time"`
	OS          string       `json:"os"`
	Ready       bool         `json:"ready"`
	LocalIPv4   string       `json:"local_ipv4"`
	GlobalIPv6  []string     `json:"global_ipv6"`
	Gateway     string       `json:"gateway"`
	STUN4       []StunResult `json:"stun_ipv4"`
	STUN6       []StunResult `json:"stun_ipv6"`
	PublicIPv4  string       `json:"public_ipv4"`
	Mapping4    string       `json:"mapping_ipv4"`
	UPnP        UPnPResult   `json:"upnp"`
	NATPMP      PMPResult    `json:"natpmp"`
	PCP         PCPResult    `json:"pcp"`
	ListenPort  int          `json:"listen_port"`
	InboundCode string       `json:"inbound_code"`
	Verdict     []string     `json:"verdict"`
}

var (
	mu     sync.Mutex
	report = Report{Tool: toolVersion, OS: runtime.GOOS + "/" + runtime.GOARCH}
	token  string
)

func main() {
	b := make([]byte, 8)
	rand.Read(b)
	token = hex.EncodeToString(b)
	report.Time = time.Now().UTC().Format(time.RFC3339)

	ln, err := net.Listen("tcp", ":0") // dual stack on Windows
	if err != nil {
		fatal("listen: %v", err)
	}
	report.ListenPort = ln.Addr().(*net.TCPAddr).Port
	go serveInbound(ln)

	web, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		fatal("local page: %v", err)
	}
	pageURL := fmt.Sprintf("http://127.0.0.1:%d/", web.Addr().(*net.TCPAddr).Port)
	go http.Serve(web, routes())

	fmt.Println("nat-test: deixe esta janela aberta / keep this window open.")
	fmt.Println("Pagina / page:", pageURL)
	openBrowser(pageURL)

	go func() {
		runChecks()
		writeReportFile()
		fmt.Println("Checagens prontas / checks done. Veja a pagina / see the page.")
	}()

	stop := make(chan os.Signal, 1)
	signal.Notify(stop, os.Interrupt, syscall.SIGTERM)
	select {
	case <-stop:
	case <-time.After(runFor):
		fmt.Println("Tempo esgotado / time is up (45 min).")
	}
	cleanup()
}

func fatal(f string, a ...any) {
	fmt.Printf("ERRO / ERROR: "+f+"\n", a...)
	fmt.Println("Aperte Enter para fechar / press Enter to close.")
	bufio.NewReader(os.Stdin).ReadString('\n')
	os.Exit(1)
}

func openBrowser(u string) {
	if runtime.GOOS == "windows" {
		exec.Command("rundll32", "url.dll,FileProtocolHandler", u).Start()
	}
}

// ---------- local page ----------

func routes() http.Handler {
	m := http.NewServeMux()
	local := func(h http.HandlerFunc) http.HandlerFunc {
		return func(w http.ResponseWriter, r *http.Request) {
			if !strings.HasPrefix(r.Host, "127.0.0.1:") { // no DNS rebinding
				http.Error(w, "forbidden", http.StatusForbidden)
				return
			}
			h(w, r)
		}
	}
	m.HandleFunc("/", local(func(w http.ResponseWriter, r *http.Request) {
		b, _ := pageFS.ReadFile("page.html")
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Write(b)
	}))
	m.HandleFunc("/report", local(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		json.NewEncoder(w).Encode(report)
	}))
	m.HandleFunc("/probe", local(func(w http.ResponseWriter, r *http.Request) {
		// Only the page itself may ask for a probe: a website open in another
		// tab can POST here too, so require a same-origin request.
		if r.Method != http.MethodPost || r.Header.Get("Origin") != "http://"+r.Host ||
			(r.Header.Get("Sec-Fetch-Site") != "" && r.Header.Get("Sec-Fetch-Site") != "same-origin") {
			http.Error(w, "forbidden", http.StatusForbidden)
			return
		}
		code, _ := io.ReadAll(io.LimitReader(r.Body, 4096))
		w.Header().Set("Content-Type", "application/json")
		json.NewEncoder(w).Encode(probe(strings.TrimSpace(string(code))))
	}))
	return m
}

func writeReportFile() {
	exe, err := os.Executable()
	if err != nil {
		return
	}
	mu.Lock()
	b, _ := json.MarshalIndent(report, "", "  ")
	mu.Unlock()
	os.WriteFile(filepath.Join(filepath.Dir(exe), "nat-test-report.json"), b, 0o644)
}

// ---------- checks ----------

func runChecks() {
	local4 := primaryIPv4()
	v6 := globalIPv6()
	gw := defaultGateway(local4)
	set(func(r *Report) { r.LocalIPv4, r.GlobalIPv6, r.Gateway = local4, v6, gw })

	var wg sync.WaitGroup
	var s4, s6 []StunResult
	var up UPnPResult
	var pmp PMPResult
	var pcp PCPResult
	wg.Add(4)
	go func() { defer wg.Done(); s4 = stunAll("udp4"); s6 = stunAll("udp6") }()
	go func() { defer wg.Done(); up = upnp(local4, v6, reportPort()) }()
	go func() { defer wg.Done(); pmp = natPMP(gw) }()
	go func() { defer wg.Done(); pcp = pcpAnnounce(gw, local4) }()
	wg.Wait()

	pub, mapping := summarizeStun(s4)
	set(func(r *Report) {
		r.STUN4, r.STUN6, r.UPnP, r.NATPMP, r.PCP = s4, s6, up, pmp, pcp
		r.PublicIPv4, r.Mapping4 = pub, mapping
		r.InboundCode = inboundCode(r)
		r.Verdict = verdict(r)
		r.Ready = true
	})
}

func set(f func(r *Report)) { mu.Lock(); f(&report); mu.Unlock() }
func reportPort() int      { mu.Lock(); defer mu.Unlock(); return report.ListenPort }

func primaryIPv4() string {
	c, err := net.Dial("udp4", "8.8.8.8:53") // no packet is sent
	if err != nil {
		return ""
	}
	defer c.Close()
	return c.LocalAddr().(*net.UDPAddr).IP.String()
}

func globalIPv6() []string {
	var out []string
	_, g, _ := net.ParseCIDR("2000::/3")
	addrs, _ := net.InterfaceAddrs()
	for _, a := range addrs {
		if n, ok := a.(*net.IPNet); ok && n.IP.To4() == nil && g.Contains(n.IP) {
			out = append(out, n.IP.String())
		}
	}
	return out
}

func defaultGateway(local4 string) string {
	if runtime.GOOS == "windows" {
		out, err := exec.Command("route", "print", "-4", "0.0.0.0").Output()
		if err == nil {
			re := regexp.MustCompile(`(?m)^\s*0\.0\.0\.0\s+0\.0\.0\.0\s+(\d+\.\d+\.\d+\.\d+)`)
			if m := re.FindSubmatch(out); m != nil {
				return string(m[1])
			}
		}
	} else if b, err := os.ReadFile("/proc/net/route"); err == nil {
		for _, l := range strings.Split(string(b), "\n")[1:] {
			f := strings.Fields(l)
			if len(f) > 2 && f[1] == "00000000" {
				v, _ := strconv.ParseUint(f[2], 16, 32)
				ip := make(net.IP, 4)
				binary.LittleEndian.PutUint32(ip, uint32(v))
				return ip.String()
			}
		}
	}
	if ip := net.ParseIP(local4).To4(); ip != nil {
		return fmt.Sprintf("%d.%d.%d.1", ip[0], ip[1], ip[2])
	}
	return ""
}

// STUN binding requests (RFC 5389) from ONE socket to several servers:
// the same mapped port everywhere means endpoint-independent mapping.
func stunAll(network string) []StunResult {
	var res []StunResult
	conn, err := net.ListenUDP(network, nil)
	if err != nil {
		return []StunResult{{Server: "-", Error: err.Error()}}
	}
	defer conn.Close()
	for _, s := range stunServers {
		r := StunResult{Server: s}
		addr, err := net.ResolveUDPAddr(network, s)
		if err != nil {
			r.Error = "no " + network + " address"
		} else if m, err := stunQuery(conn, addr); err != nil {
			r.Error = err.Error()
		} else {
			r.Mapped = m
		}
		res = append(res, r)
	}
	return res
}

func stunQuery(conn *net.UDPConn, addr *net.UDPAddr) (string, error) {
	tx := make([]byte, 12)
	rand.Read(tx)
	req := make([]byte, 20)
	binary.BigEndian.PutUint16(req[0:], 0x0001)
	binary.BigEndian.PutUint32(req[4:], 0x2112A442)
	copy(req[8:], tx)
	buf := make([]byte, 1500)
	for try := 0; try < 3; try++ {
		conn.WriteToUDP(req, addr)
		conn.SetReadDeadline(time.Now().Add(800 * time.Millisecond))
		for {
			n, _, err := conn.ReadFromUDP(buf)
			if err != nil {
				break
			}
			if n >= 20 && bytes.Equal(buf[8:20], tx) {
				return parseStun(buf[:n], tx)
			}
		}
	}
	return "", errors.New("no answer (UDP blocked?)")
}

func parseStun(b, tx []byte) (string, error) {
	magic := []byte{0x21, 0x12, 0xA4, 0x42}
	for i := 20; i+4 <= len(b); {
		t := binary.BigEndian.Uint16(b[i:])
		l := int(binary.BigEndian.Uint16(b[i+2:]))
		v := b[i+4 : min(i+4+l, len(b))]
		if (t == 0x0020 || t == 0x0001) && len(v) >= 8 {
			port := binary.BigEndian.Uint16(v[2:])
			ip := append([]byte{}, v[4:]...)
			if t == 0x0020 {
				port ^= 0x2112
				key := append(append([]byte{}, magic...), tx...)
				for k := range ip {
					ip[k] ^= key[k]
				}
			}
			return net.JoinHostPort(net.IP(ip).String(), strconv.Itoa(int(port))), nil
		}
		i += 4 + (l+3)/4*4
	}
	return "", errors.New("no mapped address in answer")
}

func summarizeStun(s []StunResult) (public, mapping string) {
	seen := map[string]bool{}
	for _, r := range s {
		if r.Mapped != "" {
			seen[r.Mapped] = true
			public, _, _ = net.SplitHostPort(r.Mapped)
		}
	}
	switch {
	case len(seen) == 0:
		mapping = "unknown (no STUN answer)"
	case len(seen) == 1 && len(s) > 1:
		mapping = "endpoint-independent"
	case len(seen) == 1:
		mapping = "unknown (one server answered)"
	default:
		mapping = "endpoint-dependent (symmetric)"
	}
	return
}

// NAT-PMP (RFC 6886): external address request to the gateway.
func natPMP(gw string) PMPResult {
	var r PMPResult
	b, err := udpAsk(gw+":5351", []byte{0, 0}, 12)
	if err != nil {
		r.Note = err.Error()
		return r
	}
	r.Answered = true
	switch {
	case b[0] == 0 && b[1] == 128 && binary.BigEndian.Uint16(b[2:]) == 0:
		r.ExternalIP = net.IP(b[8:12]).String()
	case b[0] == 2:
		r.Note = "gateway answered with PCP (version 2)"
	default:
		r.Note = fmt.Sprintf("result code %d", binary.BigEndian.Uint16(b[2:]))
	}
	return r
}

// PCP (RFC 6887): ANNOUNCE, which only tells whether a PCP server answers.
func pcpAnnounce(gw, local4 string) PCPResult {
	var r PCPResult
	req := make([]byte, 24)
	req[0] = 2
	ip := net.ParseIP(local4).To16()
	if ip != nil {
		copy(req[8:], ip)
	}
	b, err := udpAsk(gw+":5351", req, 4)
	if err != nil {
		r.Note = err.Error()
		return r
	}
	r.Answered = true
	switch {
	case b[0] == 2 && b[3] == 0:
		r.Note = "PCP supported"
	case b[0] == 2:
		r.Note = fmt.Sprintf("PCP answered, result code %d", b[3])
	default:
		r.Note = "only NAT-PMP (answered version 0)"
	}
	return r
}

func udpAsk(addr string, req []byte, minLen int) ([]byte, error) {
	c, err := net.Dial("udp4", addr)
	if err != nil {
		return nil, err
	}
	defer c.Close()
	buf := make([]byte, 1100)
	for try, wait := 0, 300*time.Millisecond; try < 4; try, wait = try+1, wait*2 {
		c.Write(req)
		c.SetReadDeadline(time.Now().Add(wait))
		if n, err := c.Read(buf); err == nil && n >= minLen {
			return buf[:n], nil
		}
	}
	return nil, errors.New("no answer")
}

// ---------- UPnP IGD ----------

type upnpService struct {
	ServiceType string `xml:"serviceType"`
	ControlURL  string `xml:"controlURL"`
}
type upnpDevice struct {
	DeviceType   string        `xml:"deviceType"`
	FriendlyName string        `xml:"friendlyName"`
	Manufacturer string        `xml:"manufacturer"`
	ModelName    string        `xml:"modelName"`
	Services     []upnpService `xml:"serviceList>service"`
	Devices      []upnpDevice  `xml:"deviceList>device"`
}
type upnpRoot struct {
	URLBase string     `xml:"URLBase"`
	Device  upnpDevice `xml:"device"`
}

var httpc = &http.Client{Timeout: 4 * time.Second}

func ssdp(local4 string) []string {
	var laddr *net.UDPAddr
	if ip := net.ParseIP(local4); ip != nil {
		laddr = &net.UDPAddr{IP: ip}
	}
	c, err := net.ListenUDP("udp4", laddr)
	if err != nil {
		return nil
	}
	defer c.Close()
	dst := &net.UDPAddr{IP: net.IPv4(239, 255, 255, 250), Port: 1900}
	for _, st := range []string{
		"urn:schemas-upnp-org:device:InternetGatewayDevice:1",
		"urn:schemas-upnp-org:device:InternetGatewayDevice:2",
		"urn:schemas-upnp-org:service:WANIPConnection:1",
		"urn:schemas-upnp-org:service:WANPPPConnection:1",
	} {
		msg := "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: " + st + "\r\n\r\n"
		c.WriteToUDP([]byte(msg), dst)
		c.WriteToUDP([]byte(msg), dst)
	}
	seen := map[string]bool{}
	var locs []string
	buf := make([]byte, 2048)
	c.SetReadDeadline(time.Now().Add(3500 * time.Millisecond))
	for {
		n, _, err := c.ReadFromUDP(buf)
		if err != nil {
			break
		}
		for _, l := range strings.Split(string(buf[:n]), "\r\n") {
			if k, v, ok := strings.Cut(l, ":"); ok && strings.EqualFold(strings.TrimSpace(k), "location") {
				v = strings.TrimSpace(v)
				if !seen[v] {
					seen[v] = true
					locs = append(locs, v)
				}
			}
		}
	}
	return locs
}

func upnp(local4 string, v6 []string, port int) UPnPResult {
	var r UPnPResult
	locs := ssdp(local4)
	if len(locs) == 0 {
		r.Error = "no UPnP gateway answered (off, or not supported)"
		return r
	}
	for _, loc := range locs {
		resp, err := httpc.Get(loc)
		if err != nil {
			continue
		}
		var root upnpRoot
		err = xml.NewDecoder(io.LimitReader(resp.Body, 1<<20)).Decode(&root)
		resp.Body.Close()
		if err != nil {
			continue
		}
		base, _ := url.Parse(loc)
		if root.URLBase != "" {
			if u, err := url.Parse(root.URLBase); err == nil {
				base = u
			}
		}
		walk(&root.Device, func(d *upnpDevice, s upnpService) {
			ctrl := s.ControlURL
			if u, err := base.Parse(ctrl); err == nil {
				ctrl = u.String()
			}
			switch {
			case r.controlURL == "" && (strings.Contains(s.ServiceType, ":WANIPConnection:") || strings.Contains(s.ServiceType, ":WANPPPConnection:")):
				r.controlURL, r.serviceType = ctrl, s.ServiceType
				r.Device = strings.TrimSpace(root.Device.Manufacturer + " " + root.Device.ModelName + " (" + root.Device.FriendlyName + ")")
			case r.v6ControlURL == "" && strings.Contains(s.ServiceType, ":WANIPv6FirewallControl:"):
				r.v6ControlURL, r.v6ServiceType = ctrl, s.ServiceType
			}
		})
	}
	if r.controlURL == "" {
		r.Error = "a UPnP device answered but has no WAN connection service"
		return r
	}
	r.Found = true
	r.Service = r.serviceType
	if out, err := soap(r.controlURL, r.serviceType, "GetExternalIPAddress", ""); err == nil {
		r.ExternalIP = tag(out, "NewExternalIPAddress")
	} else {
		r.Error = "GetExternalIPAddress: " + err.Error()
	}
	add := func(lease string) error {
		_, err := soap(r.controlURL, r.serviceType, "AddPortMapping", fmt.Sprintf(
			"<NewRemoteHost></NewRemoteHost><NewExternalPort>%d</NewExternalPort><NewProtocol>TCP</NewProtocol>"+
				"<NewInternalPort>%d</NewInternalPort><NewInternalClient>%s</NewInternalClient><NewEnabled>1</NewEnabled>"+
				"<NewPortMappingDescription>nat-test</NewPortMappingDescription><NewLeaseDuration>%s</NewLeaseDuration>",
			port, port, local4, lease))
		return err
	}
	if err := add("3600"); err != nil {
		if err2 := add("0"); err2 != nil {
			r.MappingNote = "AddPortMapping refused: " + err.Error()
		} else {
			r.MappingAdded, r.MappingNote = true, "permanent lease only (removed on exit)"
		}
	} else {
		r.MappingAdded = true
	}
	if r.v6ControlURL != "" {
		out, err := soap(r.v6ControlURL, r.v6ServiceType, "GetFirewallStatus", "")
		if err != nil {
			r.IPv6Firewall = "GetFirewallStatus: " + err.Error()
		} else {
			r.IPv6Firewall = "enabled=" + tag(out, "FirewallEnabled") + " inbound_pinhole_allowed=" + tag(out, "InboundPinholeAllowed")
			if tag(out, "InboundPinholeAllowed") == "1" && len(v6) > 0 {
				out, err := soap(r.v6ControlURL, r.v6ServiceType, "AddPinhole", fmt.Sprintf(
					"<RemoteHost></RemoteHost><RemotePort>0</RemotePort><InternalClient>%s</InternalClient>"+
						"<InternalPort>%d</InternalPort><Protocol>6</Protocol><LeaseTime>3600</LeaseTime>", v6[0], port))
				if err == nil {
					r.PinholeAdded, r.pinholeID = true, tag(out, "UniqueID")
				} else {
					r.IPv6Firewall += "; AddPinhole: " + err.Error()
				}
			}
		}
	} else {
		r.IPv6Firewall = "no WANIPv6FirewallControl service"
	}
	return r
}

func walk(d *upnpDevice, f func(*upnpDevice, upnpService)) {
	for _, s := range d.Services {
		f(d, s)
	}
	for i := range d.Devices {
		walk(&d.Devices[i], f)
	}
}

func soap(ctrl, svc, action, args string) (string, error) {
	body := `<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body>` +
		`<u:` + action + ` xmlns:u="` + svc + `">` + args + `</u:` + action + `></s:Body></s:Envelope>`
	req, err := http.NewRequest("POST", ctrl, strings.NewReader(body))
	if err != nil {
		return "", err
	}
	req.Header.Set("Content-Type", `text/xml; charset="utf-8"`)
	req.Header.Set("SOAPAction", `"`+svc+"#"+action+`"`)
	resp, err := httpc.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	b, _ := io.ReadAll(io.LimitReader(resp.Body, 1<<16))
	if resp.StatusCode != 200 {
		return "", fmt.Errorf("HTTP %d, UPnP error %s %s", resp.StatusCode, tag(string(b), "errorCode"), tag(string(b), "errorDescription"))
	}
	return string(b), nil
}

func tag(s, name string) string {
	m := regexp.MustCompile(`<(?:\w+:)?` + name + `>([^<]*)<`).FindStringSubmatch(s)
	if m == nil {
		return ""
	}
	return strings.TrimSpace(m[1])
}

func cleanup() {
	mu.Lock()
	r, port := report.UPnP, report.ListenPort
	mu.Unlock()
	if r.MappingAdded {
		soap(r.controlURL, r.serviceType, "DeletePortMapping", fmt.Sprintf(
			"<NewRemoteHost></NewRemoteHost><NewExternalPort>%d</NewExternalPort><NewProtocol>TCP</NewProtocol>", port))
	}
	if r.PinholeAdded {
		soap(r.v6ControlURL, r.v6ServiceType, "DeletePinhole", "<UniqueID>"+r.pinholeID+"</UniqueID>")
	}
}

// ---------- verdict ----------

func ipIn(ip, cidr string) bool {
	_, n, _ := net.ParseCIDR(cidr)
	p := net.ParseIP(ip)
	return p != nil && n.Contains(p)
}

func isPrivate(ip string) bool {
	return ipIn(ip, "10.0.0.0/8") || ipIn(ip, "172.16.0.0/12") || ipIn(ip, "192.168.0.0/16")
}

func verdict(r *Report) []string {
	var v []string
	wan := r.UPnP.ExternalIP
	if wan == "" {
		wan = r.NATPMP.ExternalIP
	}
	switch {
	case r.PublicIPv4 == "":
		v = append(v, "IPv4: no STUN answer, UDP to the internet seems blocked")
	case r.LocalIPv4 == r.PublicIPv4:
		v = append(v, "IPv4: this PC has the public address itself (no NAT)")
	case wan == "":
		v = append(v, "IPv4: CGNAT UNKNOWN, the router did not tell its WAN address (UPnP and NAT-PMP silent)")
	case ipIn(wan, "100.64.0.0/10"):
		v = append(v, "IPv4: CGNAT (router WAN is in 100.64.0.0/10)")
	case isPrivate(wan):
		v = append(v, "IPv4: DOUBLE NAT (router WAN is a private address: another router or the ISP's ONT in front)")
	case wan == r.PublicIPv4:
		v = append(v, "IPv4: PUBLIC address on the router (no CGNAT)")
	default:
		v = append(v, "IPv4: CGNAT or ISP NAT (router WAN differs from the public address)")
	}
	v = append(v, "IPv4 NAT mapping: "+r.Mapping4)
	switch {
	case r.UPnP.MappingAdded:
		v = append(v, "UPnP: ON, port mapping accepted")
	case r.UPnP.Found:
		v = append(v, "UPnP: ON but mapping refused ("+r.UPnP.MappingNote+")")
	default:
		v = append(v, "UPnP: OFF or absent")
	}
	if r.NATPMP.ExternalIP != "" {
		v = append(v, "NAT-PMP: ON")
	} else {
		v = append(v, "NAT-PMP: no")
	}
	if r.PCP.Answered && r.PCP.Note == "PCP supported" {
		v = append(v, "PCP: ON")
	} else {
		v = append(v, "PCP: no")
	}
	ok6 := false
	for _, s := range r.STUN6 {
		ok6 = ok6 || s.Mapped != ""
	}
	switch {
	case len(r.GlobalIPv6) == 0:
		v = append(v, "IPv6: no global address")
	case ok6:
		v = append(v, fmt.Sprintf("IPv6: global address, internet reachable outbound; router IPv6 firewall: %s", r.UPnP.IPv6Firewall))
	default:
		v = append(v, "IPv6: global address but no IPv6 STUN answer")
	}
	v = append(v, "Inbound: not known yet, ask Rafael to probe your inbound code")
	return v
}

// ---------- inbound probe ----------

type inbound struct {
	T  string   `json:"t"`
	V4 string   `json:"v4,omitempty"`
	V6 []string `json:"v6,omitempty"`
}

func inboundCode(r *Report) string {
	c := inbound{T: token}
	ext := r.UPnP.ExternalIP
	if ext == "" || !r.UPnP.MappingAdded {
		ext = r.PublicIPv4
	}
	if ext != "" {
		c.V4 = net.JoinHostPort(ext, strconv.Itoa(r.ListenPort))
	}
	for _, a := range r.GlobalIPv6 {
		c.V6 = append(c.V6, net.JoinHostPort(a, strconv.Itoa(r.ListenPort)))
	}
	b, _ := json.Marshal(c)
	return "NT1-" + base64.RawURLEncoding.EncodeToString(b)
}

func serveInbound(ln net.Listener) {
	for {
		c, err := ln.Accept()
		if err != nil {
			return
		}
		go func() {
			defer c.Close()
			c.SetDeadline(time.Now().Add(5 * time.Second))
			fmt.Fprintf(c, "nat-test-ok %s\n", token)
			fmt.Println("Conexao de entrada recebida / inbound connection from", c.RemoteAddr())
		}()
	}
}

type probeResult struct {
	Addr   string `json:"addr"`
	Family string `json:"family"`
	OK     bool   `json:"ok"`
	Note   string `json:"note"`
}

func probe(code string) []probeResult {
	raw, err := base64.RawURLEncoding.DecodeString(strings.TrimPrefix(code, "NT1-"))
	var c inbound
	if err != nil || json.Unmarshal(raw, &c) != nil || c.T == "" {
		return []probeResult{{Note: "not a valid inbound code"}}
	}
	targets := map[string]string{}
	if c.V4 != "" {
		targets[c.V4] = "IPv4"
	}
	for i, a := range c.V6 {
		if i < 3 {
			targets[a] = "IPv6"
		}
	}
	var out []probeResult
	var omu sync.Mutex
	var wg sync.WaitGroup
	for a, fam := range targets {
		wg.Add(1)
		go func() {
			defer wg.Done()
			p := probeResult{Addr: a, Family: fam}
			conn, err := net.DialTimeout("tcp", a, 5*time.Second)
			if err != nil {
				p.Note = err.Error()
			} else {
				conn.SetDeadline(time.Now().Add(5 * time.Second))
				line, _ := bufio.NewReader(conn).ReadString('\n')
				conn.Close()
				p.OK = strings.TrimSpace(line) == "nat-test-ok "+c.T
				if !p.OK {
					p.Note = "connected, but not a nat-test answer"
				}
			}
			omu.Lock()
			out = append(out, p)
			omu.Unlock()
		}()
	}
	wg.Wait()
	return out
}
