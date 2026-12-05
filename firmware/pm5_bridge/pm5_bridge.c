#include <furi.h>
#include <furi_hal.h>
#include <furi_hal_power.h>
#include <furi_hal_spi.h>
#include <expansion/expansion.h>
#include <gui/gui.h>
#include <gui/view_port.h>
#include <input/input.h>
#include <rpc/rpc_app.h>

#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CEP_SYNC_BYTE      0x55u
#define CEP_SYNC_LEN       500u
#define CEP_MAX_TX_FRAME   544u
#define CEP_MAX_RX_FRAME   2064u
#define CEP_SPI_BUF_SIZE   2080u
#define RPC_TX_CHUNK       256u
#define CEP_UART_BIT_US    (1000000u / 2400u)
#define CEP_HANDSHAKE_STR  "iamf0rupm5"
#define CEP_ACTIVITY_MS    1500u
#define CEP_MAX_RX_BURST   8u
#define PM5_FLAG_EXIT      (1u << 0)
#define PM5_FLAG_TX        (1u << 1)

typedef struct {
    bool pb2_pre;
    bool pb2_post;
    bool otg_on;
    bool otg_fault;
    bool charging;
    uint8_t attempts_sent;
    uint16_t polls;
    uint8_t last_hdr[2];
    uint8_t seen_hdr[2];
    uint8_t seen_payload[4];
    bool has_seen_hdr;
    bool has_seen_payload;
} Pm5HandshakeDiag;

typedef struct {
    RpcAppSystem* rpc;
    FuriMutex* rpc_mutex;
    FuriEventFlag* flags;
    FuriMutex* tx_mutex;
    bool tx_pending;
    size_t tx_len;
    uint8_t tx_frame[CEP_MAX_TX_FRAME];
    Gui* gui;
    ViewPort* view_port;
    Expansion* expansion;
    const FuriHalSpiBusHandle* spi;
    bool otg_was_enabled;
    volatile bool exit_requested;
    uint8_t spi_tx[CEP_SPI_BUF_SIZE];
    uint8_t spi_rx[CEP_SPI_BUF_SIZE];
} Pm5Bridge;

static bool frame_allowed(const uint8_t* data, size_t size) {
    if(!data || size < 10u || size > CEP_MAX_TX_FRAME) return false;
    if(data[0] != 'P' || data[1] != 'M' || data[2] != '3' || data[3] != 'a') return false;
    const uint16_t raw_len = (uint16_t)data[4] | ((uint16_t)data[5] << 8);
    if((raw_len & 0x8000u) == 0u) return false;
    const size_t payload_len = (size_t)(raw_len & 0x7FFFu);
    return payload_len + 10u == size;
}

static void queue_exit(Pm5Bridge* bridge) {
    bridge->exit_requested = true;
    furi_event_flag_set(bridge->flags, PM5_FLAG_EXIT);
}

static void rpc_callback(const RpcAppSystemEvent* event, void* context) {
    Pm5Bridge* bridge = context;
    if(event->type == RpcAppEventTypeSessionClose) {
        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        queue_exit(bridge);
        if(bridge->rpc) {
            rpc_system_app_set_callback(bridge->rpc, NULL, NULL);
            bridge->rpc = NULL;
        }
        furi_mutex_release(bridge->rpc_mutex);
    } else if(event->type == RpcAppEventTypeAppExit) {
        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        queue_exit(bridge);
        if(bridge->rpc) rpc_system_app_confirm(bridge->rpc, true);
        furi_mutex_release(bridge->rpc_mutex);
    } else if(event->type == RpcAppEventTypeDataExchange) {
        const uint8_t* data = event->data.bytes.ptr;
        const size_t size = event->data.bytes.size;
        bool accepted =
            !bridge->exit_requested &&
            event->data.type == RpcAppSystemEventDataTypeBytes &&
            frame_allowed(data, size);
        if(accepted) {
            furi_mutex_acquire(bridge->tx_mutex, FuriWaitForever);
            if(!bridge->tx_pending && !bridge->exit_requested) {
                memcpy(bridge->tx_frame, data, size);
                bridge->tx_len = size;
                bridge->tx_pending = true;
            } else {
                accepted = false;
            }
            furi_mutex_release(bridge->tx_mutex);
            if(accepted) furi_event_flag_set(bridge->flags, PM5_FLAG_TX);
        }
        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        if(bridge->rpc) rpc_system_app_confirm(bridge->rpc, accepted);
        furi_mutex_release(bridge->rpc_mutex);
    } else {
        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        if(bridge->rpc) rpc_system_app_confirm(bridge->rpc, false);
        furi_mutex_release(bridge->rpc_mutex);
    }
}

static void draw_callback(Canvas* canvas, void* context) {
    UNUSED(context);
    canvas_clear(canvas);
    canvas_set_font(canvas, FontPrimary);
    canvas_draw_str(canvas, 2, 13, "PM5 Bridge");
    canvas_set_font(canvas, FontSecondary);
    canvas_draw_str(canvas, 2, 31, "CEP SPI <-> RPC");
    canvas_draw_str(canvas, 2, 47, "Back to exit");
}

static void input_callback(InputEvent* input, void* context) {
    Pm5Bridge* bridge = context;
    if(input->key == InputKeyBack && input->type == InputTypeShort) queue_exit(bridge);
}

static void cep_uart_send_byte(uint8_t byte) {
    FURI_CRITICAL_ENTER();
    furi_hal_gpio_write(&gpio_ext_pb2, false);
    furi_delay_us(CEP_UART_BIT_US);
    for(uint8_t bit = 0; bit < 8u; bit++) {
        furi_hal_gpio_write(&gpio_ext_pb2, ((byte >> bit) & 0x01u) != 0u);
        furi_delay_us(CEP_UART_BIT_US);
    }
    furi_hal_gpio_write(&gpio_ext_pb2, true);
    furi_delay_us(CEP_UART_BIT_US);
    FURI_CRITICAL_EXIT();
}

static void cep_uart_send_handshake(void) {
    static const char hello[] = CEP_HANDSHAKE_STR;
    cep_uart_send_byte(0x02u);
    for(size_t i = 0; i < sizeof(hello) - 1u; i++) {
        cep_uart_send_byte((uint8_t)hello[i]);
    }
}

static bool cep_wait_pb2_idle(Pm5Bridge* bridge, uint32_t timeout_ms) {
    const uint32_t start = furi_get_tick();
    while(!bridge->exit_requested && (furi_get_tick() - start) < timeout_ms) {
        if(furi_hal_gpio_read(&gpio_ext_pb2)) return true;
        furi_delay_ms(20);
    }
    return furi_hal_gpio_read(&gpio_ext_pb2);
}

static bool cep_perform_handshake(Pm5Bridge* bridge, Pm5HandshakeDiag* diag) {
    for(uint8_t attempt = 0; attempt < 3u && !bridge->exit_requested; attempt++) {
        if(!cep_wait_pb2_idle(bridge, 300u)) {
            continue;
        }
        diag->attempts_sent++;
        cep_uart_send_handshake();
        furi_delay_ms(20);

        const uint32_t start = furi_get_tick();
        while(!bridge->exit_requested && (furi_get_tick() - start) < 1200u) {
            uint8_t hdr[2] = {0, 0};
            uint8_t resp[64] = {0};
            bool matched = false;

            furi_hal_spi_acquire(bridge->spi);
            if(furi_hal_spi_bus_trx(bridge->spi, NULL, hdr, sizeof(hdr), 100)) {
                diag->polls++;
                diag->last_hdr[0] = hdr[0];
                diag->last_hdr[1] = hdr[1];
                if((hdr[0] != 0x00u || hdr[1] != 0x00u) &&
                   (hdr[0] != 0xFFu || hdr[1] != 0xFFu) && !diag->has_seen_hdr) {
                    diag->seen_hdr[0] = hdr[0];
                    diag->seen_hdr[1] = hdr[1];
                    diag->has_seen_hdr = true;
                }

                const uint16_t len = (uint16_t)hdr[0] | ((uint16_t)hdr[1] << 8);
                if(len > 0u && len <= sizeof(resp) &&
                   furi_hal_spi_bus_trx(bridge->spi, NULL, resp, len, 100)) {
                    if(!diag->has_seen_payload) {
                        const size_t copy_len = (len < 4u) ? len : 4u;
                        memcpy(diag->seen_payload, resp, copy_len);
                        diag->has_seen_payload = true;
                    }
                    for(size_t i = 0; i + 3u <= len; i++) {
                        if(memcmp(resp + i, "yes", 3) == 0) {
                            matched = true;
                            break;
                        }
                    }
                }
            }
            furi_hal_spi_release(bridge->spi);

            if(matched) return true;
            furi_delay_ms(10);
        }
    }
    return false;
}

static void cep_forward_rpc(Pm5Bridge* bridge, const uint8_t* data, size_t len) {
    for(size_t off = 0; off < len && !bridge->exit_requested; off += RPC_TX_CHUNK) {
        const size_t chunk = (len - off > RPC_TX_CHUNK) ? RPC_TX_CHUNK : (len - off);
        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        if(bridge->rpc) rpc_system_app_exchange_data(bridge->rpc, data + off, chunk);
        furi_mutex_release(bridge->rpc_mutex);
    }
}

static void cep_poll_replies(Pm5Bridge* bridge, uint32_t* last_activity) {
    for(uint8_t frame_idx = 0; frame_idx < CEP_MAX_RX_BURST && !bridge->exit_requested; frame_idx++) {
        uint8_t hdr[2] = {0, 0};
        furi_hal_spi_acquire(bridge->spi);
        bool ok = furi_hal_spi_bus_trx(bridge->spi, NULL, hdr, sizeof(hdr), 100);
        const uint16_t len = (uint16_t)hdr[0] | ((uint16_t)hdr[1] << 8);
        if(!ok || len < 12u || len > CEP_MAX_RX_FRAME) {
            furi_hal_spi_release(bridge->spi);
            break;
        }

        const size_t wire_len = (size_t)len + 2u;
        memset(bridge->spi_tx, 0xFF, len);
        bridge->spi_tx[len] = CEP_SYNC_BYTE;
        bridge->spi_tx[len + 1u] = CEP_SYNC_BYTE;
        ok = furi_hal_spi_bus_trx_dma(bridge->spi, bridge->spi_tx, bridge->spi_rx, wire_len, 100);
        furi_hal_spi_release(bridge->spi);

        if(!ok) break;
        if(memcmp(bridge->spi_rx, "PM3b", 4) != 0 && memcmp(bridge->spi_rx, "PM3a", 4) != 0) break;

        *last_activity = furi_get_tick();
        cep_forward_rpc(bridge, bridge->spi_rx, len);
    }
}

int32_t pm5_bridge_app(void* args) {
    unsigned long rpc_address = 0;
    if(!args || sscanf(args, "RPC %lX", &rpc_address) != 1 || !rpc_address) return 1;

    Pm5Bridge* bridge = calloc(1, sizeof(Pm5Bridge));
    if(!bridge) return 1;

    Pm5HandshakeDiag diag = {0};
    bridge->rpc = (RpcAppSystem*)rpc_address;
    bridge->rpc_mutex = furi_mutex_alloc(FuriMutexTypeNormal);
    bridge->flags = furi_event_flag_alloc();
    bridge->tx_mutex = furi_mutex_alloc(FuriMutexTypeNormal);
    bridge->spi = &furi_hal_spi_bus_handle_external;

    bridge->expansion = furi_record_open(RECORD_EXPANSION);
    expansion_disable(bridge->expansion);

    furi_hal_power_insomnia_enter();

    furi_hal_gpio_init_simple(&gpio_ext_pb2, GpioModeOutputOpenDrain);
    furi_hal_gpio_write(&gpio_ext_pb2, true);
    furi_delay_ms(5);
    diag.pb2_pre = furi_hal_gpio_read(&gpio_ext_pb2);

    furi_hal_gpio_init_simple(&gpio_ext_pc3, GpioModeOutputPushPull);
    furi_hal_gpio_write(&gpio_ext_pc3, true);
    furi_hal_spi_bus_handle_init(bridge->spi);

    bridge->otg_was_enabled = furi_hal_power_is_otg_enabled();
    if(!bridge->otg_was_enabled) {
        for(size_t attempt = 0; attempt < 3u && !furi_hal_power_is_otg_enabled(); attempt++) {
            if(furi_hal_power_enable_otg()) break;
            furi_delay_ms(10);
        }
    }
    furi_delay_ms(500);

    diag.pb2_post = furi_hal_gpio_read(&gpio_ext_pb2);
    diag.otg_on = furi_hal_power_is_otg_enabled();
    diag.otg_fault = furi_hal_power_check_otg_fault();
    diag.charging = furi_hal_power_is_charging();

    bridge->gui = furi_record_open(RECORD_GUI);
    bridge->view_port = view_port_alloc();
    view_port_draw_callback_set(bridge->view_port, draw_callback, bridge);
    view_port_input_callback_set(bridge->view_port, input_callback, bridge);
    gui_add_view_port(bridge->gui, bridge->view_port, GuiLayerFullscreen);

    furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
    rpc_system_app_set_callback(bridge->rpc, rpc_callback, bridge);
    furi_mutex_release(bridge->rpc_mutex);

    const bool handshake_ok = cep_perform_handshake(bridge, &diag);
    if(!handshake_ok) {
        char err_text[128];
        snprintf(
            err_text,
            sizeof(err_text),
            "Proxmark 5 CEP handshake failed (otg=%u chg=%u flt=%u pb2=%u/%u sent=%u polls=%u hdr=%02X%02X seen=%02X%02X data=%02X%02X%02X%02X)",
            diag.otg_on ? 1u : 0u,
            diag.charging ? 1u : 0u,
            diag.otg_fault ? 1u : 0u,
            diag.pb2_pre ? 1u : 0u,
            diag.pb2_post ? 1u : 0u,
            (unsigned)diag.attempts_sent,
            (unsigned)diag.polls,
            diag.last_hdr[0],
            diag.last_hdr[1],
            diag.seen_hdr[0],
            diag.seen_hdr[1],
            diag.seen_payload[0],
            diag.seen_payload[1],
            diag.seen_payload[2],
            diag.seen_payload[3]);

        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        if(bridge->rpc) {
            rpc_system_app_set_error_code(bridge->rpc, 2);
            rpc_system_app_set_error_text(bridge->rpc, err_text);
        }
        furi_mutex_release(bridge->rpc_mutex);
    } else {
        furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
        if(bridge->rpc && !bridge->exit_requested) {
            rpc_system_app_send_started(bridge->rpc);
        }
        furi_mutex_release(bridge->rpc_mutex);

        bool running = true;
        uint32_t last_activity = furi_get_tick();
        while(running && !bridge->exit_requested) {
            const uint32_t poll_ms =
                ((furi_get_tick() - last_activity) < CEP_ACTIVITY_MS) ? 5u : 20u;
            const uint32_t fired = furi_event_flag_wait(
                bridge->flags, PM5_FLAG_EXIT | PM5_FLAG_TX, FuriFlagWaitAny, poll_ms);
            if((fired & FuriFlagError) == 0u) {
                if((fired & PM5_FLAG_EXIT) != 0u) {
                    running = false;
                    break;
                }
                if((fired & PM5_FLAG_TX) != 0u && !bridge->exit_requested) {
                    size_t tx_len = 0u;
                    memset(bridge->spi_tx, CEP_SYNC_BYTE, CEP_SYNC_LEN);
                    furi_mutex_acquire(bridge->tx_mutex, FuriWaitForever);
                    if(bridge->tx_pending) {
                        tx_len = bridge->tx_len;
                        bridge->spi_tx[CEP_SYNC_LEN] = (uint8_t)(tx_len & 0xFFu);
                        bridge->spi_tx[CEP_SYNC_LEN + 1u] = (uint8_t)((tx_len >> 8) & 0xFFu);
                        memcpy(bridge->spi_tx + CEP_SYNC_LEN + 2u, bridge->tx_frame, tx_len);
                        bridge->tx_pending = false;
                    }
                    furi_mutex_release(bridge->tx_mutex);

                    if(tx_len > 0u) {
                        const size_t total = CEP_SYNC_LEN + 2u + tx_len + 1u;
                        bridge->spi_tx[CEP_SYNC_LEN + 2u + tx_len] = 0x00u;

                        furi_hal_spi_acquire(bridge->spi);
                        furi_hal_spi_bus_trx_dma(
                            bridge->spi, bridge->spi_tx, bridge->spi_rx, total, 100);
                        furi_hal_spi_release(bridge->spi);

                        last_activity = furi_get_tick();
                    }
                }
            }
            if(!bridge->exit_requested) cep_poll_replies(bridge, &last_activity);
        }
    }

    furi_hal_power_insomnia_exit();
    furi_hal_spi_bus_handle_deinit(bridge->spi);
    furi_hal_gpio_init_simple(&gpio_ext_pb2, GpioModeInput);
    furi_hal_gpio_init_simple(&gpio_ext_pc3, GpioModeInput);
    gui_remove_view_port(bridge->gui, bridge->view_port);
    view_port_free(bridge->view_port);
    furi_record_close(RECORD_GUI);
    if(!bridge->otg_was_enabled && furi_hal_power_is_otg_enabled()) {
        furi_hal_power_disable_otg();
    }
    expansion_enable(bridge->expansion);
    furi_record_close(RECORD_EXPANSION);

    furi_mutex_acquire(bridge->rpc_mutex, FuriWaitForever);
    if(bridge->rpc) {
        rpc_system_app_set_callback(bridge->rpc, NULL, NULL);
        rpc_system_app_send_exited(bridge->rpc);
        bridge->rpc = NULL;
    }
    furi_mutex_release(bridge->rpc_mutex);

    furi_event_flag_free(bridge->flags);
    furi_mutex_free(bridge->tx_mutex);
    furi_mutex_free(bridge->rpc_mutex);
    free(bridge);
    return handshake_ok ? 0 : 2;
}
