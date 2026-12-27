#ifdef _WIN32
#include <winsock2.h>
#endif
#include <freerdp/config.h>
#include <freerdp/dvc.h>
#include <urbdrc_main.h>
#include <libusb.h>

typedef struct {
    uint16_t vendor, product;
    uint8_t bus, address;
} UsbId;

extern IWTSPlugin *term_usb_plugin(void *);
extern void term_usb_device(void *, const UsbId *, const char *, int);

static BOOL same_device(const UsbId *a, const UsbId *b) {
    return a->vendor == b->vendor && a->product == b->product &&
           a->bus == b->bus && a->address == b->address;
}

static BOOL selectable(libusb_device *dev, const struct libusb_device_descriptor *desc) {
    if (desc->bDeviceClass == LIBUSB_CLASS_HUB || !libusb_get_port_number(dev))
        return FALSE;
    struct libusb_config_descriptor *cfg = NULL;
    if (libusb_get_active_config_descriptor(dev, &cfg) != 0 &&
        libusb_get_config_descriptor(dev, 0, &cfg) != 0)
        return FALSE;
    BOOL allowed = cfg->bNumInterfaces > 0;
    for (int i = 0; i < cfg->bNumInterfaces; i++) {
        const struct libusb_interface *iface = &cfg->interface[i];
        if (!iface->num_altsetting)
            allowed = FALSE;
        for (int n = 0; n < iface->num_altsetting; n++) {
            const struct libusb_interface_descriptor *d = &iface->altsetting[n];
            if (d->bInterfaceClass == LIBUSB_CLASS_HUB ||
                (d->bInterfaceClass == LIBUSB_CLASS_HID &&
                 (d->bInterfaceProtocol == 1 || d->bInterfaceProtocol == 2)))
                allowed = FALSE;
        }
    }
    libusb_free_config_descriptor(cfg);
    return allowed;
}

static BOOL redirected(IUDEVMAN *manager, const UsbId *id) {
    BOOL found = FALSE;
    manager->loading_lock(manager);
    manager->rewind(manager);
    while (manager->has_next(manager)) {
        IUDEVICE *device = manager->get_next(manager);
        if (device->get_bus_number(device) == id->bus && device->get_dev_number(device) == id->address &&
            device->query_device_descriptor(device, ID_VENDOR) == id->vendor &&
            device->query_device_descriptor(device, ID_PRODUCT) == id->product) {
            found = TRUE;
            break;
        }
    }
    manager->loading_unlock(manager);
    return found;
}

static BOOL usb_ready(IUDEVMAN *manager) {
    if (!manager)
        return FALSE;
    manager->loading_lock(manager);
    BOOL ready = manager->controlChannel != NULL;
    manager->loading_unlock(manager);
    return ready;
}

int term_usb_devices(void *session, const UsbId *change, int attach, void *list) {
    URBDRC_PLUGIN *plugin = (URBDRC_PLUGIN *)term_usb_plugin(session);
    IUDEVMAN *manager = plugin ? plugin->udevman : NULL;
    BOOL changed = !change;
    if (change && !attach && manager && redirected(manager, change)) {
        del_device(manager, DEVICE_ADD_FLAG_ALL, change->bus, change->address, change->vendor, change->product);
        changed = !redirected(manager, change);
    }

    libusb_context *ctx = NULL;
    if (libusb_init(&ctx) != 0)
        return -2;
    BOOL use_usbdk = FALSE;
#if defined(_WIN32) && LIBUSB_API_VERSION >= 0x01000106
    use_usbdk = libusb_set_option(ctx, LIBUSB_OPTION_USE_USBDK) == LIBUSB_SUCCESS;
#endif
    libusb_device **devices = NULL;
    ssize_t count = libusb_get_device_list(ctx, &devices);
    for (ssize_t i = 0; i < count; i++) {
        libusb_device *dev = devices[i];
        struct libusb_device_descriptor desc;
        if (libusb_get_device_descriptor(dev, &desc) != 0)
            continue;
        UsbId id = {desc.idVendor, desc.idProduct, libusb_get_bus_number(dev), libusb_get_device_address(dev)};
        BOOL active = manager && redirected(manager, &id);
        if (!active && !selectable(dev, &desc))
            continue;

        unsigned char name[256] = {0};
        libusb_device_handle *handle = NULL;
        if (!use_usbdk && desc.iProduct && libusb_open(dev, &handle) == 0) {
            libusb_get_string_descriptor_ascii(handle, desc.iProduct, name, sizeof(name) - 1);
            libusb_close(handle);
        }
        if (change && attach && same_device(&id, change) && usb_ready(manager)) {
            if (!active) {
                add_device(manager, DEVICE_ADD_FLAG_BUS | DEVICE_ADD_FLAG_DEV | DEVICE_ADD_FLAG_REGISTER,
                           id.bus, id.address, 0, 0);
                active = redirected(manager, &id);
            }
            changed = active;
        }
        term_usb_device(list, &id, (const char *)name, active);
    }
    if (devices)
        libusb_free_device_list(devices, 1);
    libusb_exit(ctx);
    if (count < 0)
        return -2;
    if (!manager)
        return -3;
    if (!usb_ready(manager))
        return -1;
    return changed ? 1 : 0;
}
