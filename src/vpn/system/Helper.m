#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <SystemConfiguration/SystemConfiguration.h>
#include <arpa/inet.h>
#include <fcntl.h>
#include <launch.h>
#include <net/if.h>
#include <net/if_utun.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/kern_control.h>
#include <sys/sys_domain.h>
#include <sys/un.h>

static bool authorized(int fd, uid_t owner, SecRequirementRef requirement) {
    uid_t uid;
    gid_t gid;
    audit_token_t token;
    socklen_t len = sizeof(token);
    if (getpeereid(fd, &uid, &gid) || uid != owner ||
        getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &len) || len != sizeof(token))
        return false;
    NSDictionary *guest = @{(__bridge NSString *)kSecGuestAttributeAudit:
                                [NSData dataWithBytes:&token length:len]};
    SecCodeRef code = NULL;
    if (SecCodeCopyGuestWithAttributes(NULL, (__bridge CFDictionaryRef)guest, 0, &code))
        return false;
    bool valid = SecCodeCheckValidity(code, 0, requirement) == errSecSuccess;
    CFRelease(code);
    return valid;
}

static int openTunnel(char name[IFNAMSIZ]) {
    int fd = socket(PF_SYSTEM, SOCK_DGRAM, SYSPROTO_CONTROL);
    if (fd < 0) return -1;
    struct ctl_info info = {.ctl_name = UTUN_CONTROL_NAME};
    struct sockaddr_ctl addr = {
        .sc_len = sizeof(addr), .sc_family = AF_SYSTEM, .ss_sysaddr = AF_SYS_CONTROL
    };
    socklen_t len = IFNAMSIZ;
    if (ioctl(fd, CTLIOCGINFO, &info) == 0) {
        addr.sc_id = info.ctl_id;
        if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0 &&
            getsockopt(fd, SYSPROTO_CONTROL, UTUN_OPT_IFNAME, name, &len) == 0 &&
            len <= IFNAMSIZ && strnlen(name, IFNAMSIZ) < IFNAMSIZ && !strncmp(name, "utun", 4))
            return fd;
    }
    close(fd);
    return -1;
}

static bool ip(id value, int family) {
    struct in6_addr bytes;
    return [value isKindOfClass:NSString.class] && [value length] < INET6_ADDRSTRLEN &&
           strlen([value UTF8String]) == [value length] &&
           inet_pton(family, [value UTF8String], &bytes) == 1;
}

static bool number(id value, int min, int max) {
    return [value isKindOfClass:NSNumber.class] && [value intValue] >= min &&
           [value intValue] <= max && [value doubleValue] == [value intValue];
}

static bool array(id value, size_t max) {
    return [value isKindOfClass:NSArray.class] && [value count] <= max;
}

static NSArray *routes(NSArray *list, bool v6, bool excluded) {
    if (!array(list, 512)) return nil;
    NSMutableArray *result = [NSMutableArray array];
    NSString *mask = v6 ? @"PrefixLength" : @"SubnetMask";
    for (NSArray *pair in list) {
        if (!array(pair, 2) || pair.count != 2 || !ip(pair[0], v6 ? AF_INET6 : AF_INET))
            return nil;
        if (v6) {
            if (!number(pair[1], 0, 128)) return nil;
        } else {
            if (!ip(pair[1], AF_INET)) return nil;
            uint32_t bits = ~ntohl(inet_addr([pair[1] UTF8String]));
            if (bits & (bits + 1)) return nil;
        }
        if (!excluded && [pair[1] isEqual:(v6 ? (id)@0 : @"0.0.0.0")]) {
            id half = v6 ? (id)@1 : @"128.0.0.0";
            [result addObject:@{@"DestinationAddress": v6 ? @"::" : @"0.0.0.0", mask:half}];
            [result addObject:@{@"DestinationAddress": v6 ? @"8000::" : @"128.0.0.0", mask:half}];
        } else {
            [result addObject:@{@"DestinationAddress":pair[0], mask:pair[1]}];
        }
    }
    return result;
}

static bool domains(NSArray *list) {
    if (!array(list, 64)) return false;
    NSCharacterSet *invalid = [[NSCharacterSet characterSetWithCharactersInString:
        @"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_."] invertedSet];
    for (NSString *name in list) {
        if (![name isKindOfClass:NSString.class] || !name.length || name.length > 254 ||
            [name rangeOfCharacterFromSet:invalid].location != NSNotFound) return false;
    }
    return true;
}

static NSDictionary *configuration(NSDictionary *plan, NSString *name) {
    if (![plan isKindOfClass:NSDictionary.class] || !number(plan[@"mtu"], 576, 65475))
        return nil;
    NSMutableDictionary *values = [NSMutableDictionary dictionary];
    NSString *base = [NSString stringWithFormat:@"State:/Network/Service/app.termian.%@/", name];
    for (int v6 = 0; v6 <= 1; v6++) {
        id address = plan[v6 ? @"v6" : @"v4"];
        if (address == NSNull.null) continue;
        if (!ip(address, v6 ? AF_INET6 : AF_INET)) return nil;
        NSArray *include = routes(plan[v6 ? @"routes6" : @"routes4"], v6, false);
        NSArray *exclude = routes(plan[v6 ? @"excludes6" : @"excludes4"], v6, true);
        if (!include || !exclude) return nil;
        values[[base stringByAppendingString:v6 ? @"IPv6" : @"IPv4"]] = @{
            @"InterfaceName":name, @"ConfirmedInterfaceName":name, @"Addresses":@[address],
            (v6 ? @"PrefixLength" : @"SubnetMasks"): v6 ? @[@128] : @[@"255.255.255.255"],
            @"AdditionalRoutes":include, @"ExcludedRoutes":exclude
        };
    }
    NSArray *dns = plan[@"dns"], *split = plan[@"split"];
    if (!values.count || !array(dns, 32) || !domains(split) || !domains(plan[@"domains"]))
        return nil;
    for (id server in dns) {
        if (!ip(server, AF_INET) && !ip(server, AF_INET6)) return nil;
    }
    if (dns.count) {
        values[[base stringByAppendingString:@"DNS"]] = @{
            @"ServerAddresses":dns, @"SearchDomains":plan[@"domains"], @"SearchOrder":@1,
            @"SupplementalMatchDomains":split.count ? split : @[@""]
        };
    }
    return values;
}

static bool ifconfig(NSArray *args) {
    NSTask *task = [NSTask new];
    task.executableURL = [NSURL fileURLWithPath:@"/sbin/ifconfig"];
    task.arguments = args;
    task.environment = @{};
    if (![task launchAndReturnError:NULL]) return false;
    [task waitUntilExit];
    return task.terminationStatus == 0;
}

static bool transfer(int fd, void *data, size_t count, bool sending) {
    while (count) {
        ssize_t n = sending ? write(fd, data, count) : read(fd, data, count);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        count -= n;
        data = (uint8_t *)data + n;
    }
    return true;
}

static size_t readFrame(int fd, void *data, size_t max) {
    uint32_t size;
    if (!transfer(fd, &size, sizeof(size), false)) return 0;
    size = ntohl(size);
    return size <= max && transfer(fd, data, size, false) ? size : 0;
}

static void forwardPackets(int client, int tun, bool ipv4, bool ipv6) {
    struct pollfd fds[] = {{client, POLLIN, 0}, {tun, POLLIN, 0}};
    struct { uint32_t header; uint8_t bytes[65535]; } frame;
    for (;;) {
        if (poll(fds, 2, -1) < 0) {
            if (errno == EINTR) continue;
            return;
        }
        if ((fds[0].revents | fds[1].revents) & (POLLERR | POLLHUP | POLLNVAL)) return;
        if (fds[0].revents & POLLIN) {
            size_t len = readFrame(client, frame.bytes, sizeof(frame.bytes));
            if (!len) return;
            int version = frame.bytes[0] >> 4;
            if (ipv4 && version == 4 && len >= 20) frame.header = htonl(AF_INET);
            else if (ipv6 && version == 6 && len >= 40) frame.header = htonl(AF_INET6);
            else continue;
            if (write(tun, &frame, len + 4) < 0 && errno != ENOBUFS && errno != EAGAIN) return;
        }
        if (fds[1].revents & POLLIN) {
            ssize_t len = read(tun, &frame, sizeof(frame));
            if (len <= 4) return;
            int family = ntohl(frame.header);
            if (!(ipv4 && family == AF_INET) && !(ipv6 && family == AF_INET6)) continue;
            frame.header = htonl(len - 4);
            if (!transfer(client, &frame, len, true)) return;
        }
    }
}

static void serve(int client) {
    struct timeval limit = {.tv_sec = 5};
    if (fcntl(client, F_SETFL, 0) ||
        setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &limit, sizeof(limit)) ||
        setsockopt(client, SOL_SOCKET, SO_SNDTIMEO, &limit, sizeof(limit))) return;
    uint8_t ready = 1;
    struct pollfd p = {client, POLLIN, 0};
    if (write(client, &ready, 1) != 1 || poll(&p, 1, 75000) <= 0) return;
    NSMutableData *data = [NSMutableData dataWithLength:131072];
    data.length = readFrame(client, data.mutableBytes, data.length);
    if (!data.length) return;
    NSDictionary *plan = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    if (![plan isKindOfClass:NSDictionary.class] || !number(plan[@"block4"], 0, 1) ||
        !number(plan[@"block6"], 0, 1)) return;
    char interface[IFNAMSIZ] = {0};
    int tun = openTunnel(interface);
    if (tun < 0) return;
    NSString *name = @(interface);
    NSDictionary *values = configuration(plan, name);
    id v4 = plan[@"v4"], v6 = plan[@"v6"];
    if (values &&
        (v4 == NSNull.null || ifconfig(@[name, @"inet", v4, v4, @"netmask", @"255.255.255.255"])) &&
        (v6 == NSNull.null || ifconfig(@[name, @"inet6", v6, @"prefixlen", @"128", @"alias"])) &&
        ifconfig(@[name, @"mtu", [plan[@"mtu"] stringValue], @"up"])) {
        NSDictionary *options = @{(__bridge NSString *)kSCDynamicStoreUseSessionKeys:@YES};
        SCDynamicStoreRef store = SCDynamicStoreCreateWithOptions(NULL, CFSTR("Termian VPN"),
                                            (__bridge CFDictionaryRef)options, NULL, NULL);
        if (store) {
            if (SCDynamicStoreSetMultiple(store, (__bridge CFDictionaryRef)values, NULL, NULL) &&
                write(client, &ready, 1) == 1) {
                forwardPackets(client, tun, v4 != NSNull.null && [plan[@"block4"] isEqual:@NO],
                               v6 != NSNull.null && [plan[@"block6"] isEqual:@NO]);
            }
            CFRelease(store);
        }
    }
    close(tun);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (geteuid() != 0 || argc != 3) return 1;
        uid_t owner = (uid_t)strtoul(argv[1], NULL, 10);
        NSString *rule = [NSString stringWithFormat:@"cdhash H\"%s\"", argv[2]];
        SecRequirementRef requirement = NULL;
        if (!owner || SecRequirementCreateWithString((__bridge CFStringRef)rule, 0, &requirement))
            return 1;
        int *fds;
        size_t count;
        if (launch_activate_socket("VPN", &fds, &count) || count != 1) return 1;
        signal(SIGPIPE, SIG_IGN);
        struct pollfd listener = {fds[0], POLLIN, 0};
        while (poll(&listener, 1, 30000) > 0) {
            @autoreleasepool {
                int client = accept(listener.fd, NULL, NULL);
                if (client < 0) break;
                if (authorized(client, owner, requirement)) serve(client);
                close(client);
            }
        }
        free(fds);
        CFRelease(requirement);
    }
    return 0;
}
