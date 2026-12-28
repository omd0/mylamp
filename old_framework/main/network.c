#include <stdio.h>
#include <string.h>
#include "esp_event.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_ota_ops.h"
#include "esp_wifi.h"
#include "freertos/event_groups.h"
#include "freertos/task.h"
#include "mdns.h"
#include "nvs_flash.h"
#include "lamp.h"

static EventGroupHandle_t events;
static nvs_handle_t storage;
enum { ONLINE = BIT0, DISCONNECTED = BIT1 };
typedef struct {
    char ssid[33];
    char password[64];
} credentials_t;

static void start_mdns(void)
{
    esp_err_t err = mdns_init();
    if (err == ESP_OK) {
        err = mdns_hostname_set("mylamp");
    }
    if (err != ESP_OK) {
        ESP_LOGW("lamp", "mDNS unavailable (%s); use the IP address", esp_err_to_name(err));
        return;
    }
    ESP_LOGI("lamp", "Local address: http://mylamp.local/");
    ESP_ERROR_CHECK_WITHOUT_ABORT(mdns_service_add("MyLamp", "_http", "_tcp", 80, NULL, 0));
}

static void wifi_event(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    if (base == IP_EVENT) {
        ip_event_got_ip_t *event = data;
        ESP_LOGI("lamp", "Control: http://" IPSTR "/", IP2STR(&event->ip_info.ip));
        xEventGroupClearBits(events, DISCONNECTED);
        xEventGroupSetBits(events, ONLINE);
    } else {
        xEventGroupClearBits(events, ONLINE);
        xEventGroupSetBits(events, DISCONNECTED);
    }
}

static esp_err_t page(httpd_req_t *req)
{
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    httpd_resp_set_hdr(req, "X-Frame-Options", "DENY");
    return httpd_resp_sendstr(req, req->user_ctx);
}

static esp_err_t provision(httpd_req_t *req)
{
    char body[97];
    if (!httpd_req_get_hdr_value_len(req, "X-Setup") || !req->content_len ||
        req->content_len >= sizeof(body)) {
        httpd_resp_send_err(req, HTTPD_400_BAD_REQUEST, "Invalid setup request");
        return ESP_FAIL;
    }
    size_t used = 0;
    while (used < req->content_len) {
        int n = httpd_req_recv(req, body + used, req->content_len - used);
        if (n <= 0) {
            return ESP_FAIL;
        }
        used += n;
    }
    body[used] = 0;
    char *separator = strchr(body, '\n');
    if (strlen(body) != used || !separator || separator == body || separator - body > 32 ||
        strlen(separator + 1) < 8 || strlen(separator + 1) > 63 || strchr(separator + 1, '\n')) {
        return httpd_resp_send_err(req, HTTPD_400_BAD_REQUEST, "SSID: 1-32 bytes. Password: 8-63 bytes.");
    }
    *separator = 0;
    credentials_t saved = {0};
    memcpy(saved.ssid, body, separator - body);
    memcpy(saved.password, separator + 1, strlen(separator + 1));
    if (nvs_set_blob(storage, "wifi", &saved, sizeof(saved)) != ESP_OK || nvs_commit(storage) != ESP_OK) {
        return httpd_resp_send_500(req);
    }
    restart_after_reply(req, "Saved. Rejoin your home Wi-Fi and open http://mylamp.local/ "
                             "If setup returns, check the password.");
    return ESP_OK;
}

#define PAGE "<!doctype html><meta name=viewport content='width=device-width,initial-scale=1'>" \
    "<title>MyLamp</title><style>body{font:18px system-ui;background:#172121;color:#fff5df;" \
    "max-width:22em;margin:10vh auto;padding:1em}input,button{font:inherit;box-sizing:border-box;" \
    "width:100%;margin:.5em 0 1em;padding:.65em;border:0;border-radius:.5em;accent-color:#ffcb84}" \
    "button{background:#ffcb84;color:#172121}output{display:block}</style><h1>MyLamp</h1>"

static const char setup_page[] = PAGE
    "<form><label>2.4 GHz network<input id=ssid maxlength=32 required></label>"
    "<label>Password<input id=pass type=password minlength=8 maxlength=63 required></label>"
    "<button>Save and connect</button></form><output id=msg></output>"
    "<script>document.forms[0].onsubmit=async e=>{e.preventDefault();try{msg.textContent=await "
    "(await fetch('/wifi',{method:'POST',headers:{'X-Setup':'1'},body:ssid.value+'\\n'+pass.value})).text()}"
    "catch{msg.textContent='Connection lost. Check the lamp network.'}}</script>";

static const char control_page[] = PAGE
    "<label>Brightness<input type=range min=1 max=100 value=50 id=level></label>"
    "<label>Cool to warm<input type=range min=0 max=100 value=50 id=warm></label>"
    "<button id=apply>Turn on / apply</button><button id=off>Turn off</button><output id=msg></output>"
    "<script>const pct=x=>String(x).padStart(3,'0');async function send(b){try{msg.textContent=await "
    "(await fetch('/light',{method:'POST',headers:{'X-Lamp':pct(b)+','+pct(warm.value)}})).text()}"
    "catch{msg.textContent='Lamp unreachable'}}apply.onclick=()=>send(level.value);off.onclick=()=>send(0)</script>";

static httpd_handle_t start_server(bool setup)
{
    httpd_config_t config = HTTPD_DEFAULT_CONFIG();
    config.stack_size = 8192;
    config.lru_purge_enable = true;
    httpd_handle_t server;
    ESP_ERROR_CHECK(httpd_start(&server, &config));
    const httpd_uri_t root = {.uri = "/", .method = HTTP_GET, .handler = page,
                              .user_ctx = (void *)(setup ? setup_page : control_page)};
    const httpd_uri_t action = {.uri = setup ? "/wifi" : "/light", .method = HTTP_POST,
                                .handler = setup ? provision : lamp_control};
    const httpd_uri_t update = {.uri = "/ota", .method = HTTP_POST, .handler = update_firmware};
    ESP_ERROR_CHECK(httpd_register_uri_handler(server, &root));
    ESP_ERROR_CHECK(httpd_register_uri_handler(server, &action));
    if (!setup) {
        ESP_ERROR_CHECK(httpd_register_uri_handler(server, &update));
    }
    return server;
}

static bool connect_station(void)
{
    TickType_t start = xTaskGetTickCount();
    const TickType_t timeout = pdMS_TO_TICKS(30000);
    while (xTaskGetTickCount() - start < timeout) {
        xEventGroupClearBits(events, DISCONNECTED);
        if (xEventGroupGetBits(events) & ONLINE) {
            return true;
        }
        TickType_t elapsed = xTaskGetTickCount() - start;
        if (elapsed < timeout && esp_wifi_connect() == ESP_OK) {
            EventBits_t bits = xEventGroupWaitBits(events, ONLINE | DISCONNECTED, pdFALSE, pdFALSE,
                                                   timeout - elapsed);
            if (bits & ONLINE) {
                return true;
            }
        }
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
    return false;
}

static void setup_ap(bool retry)
{
    wifi_config_t ap = {.ap = {
        .password = "MyLamp-Setup",
        .authmode = WIFI_AUTH_WPA2_PSK,
        .max_connection = 1,
        .channel = 1,
    }};
    uint8_t mac[6];
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_AP));
    ESP_ERROR_CHECK(esp_wifi_get_mac(WIFI_IF_AP, mac));
    snprintf((char *)ap.ap.ssid, sizeof(ap.ap.ssid), "MyLamp-%02X%02X%02X", mac[3], mac[4], mac[5]);
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_AP, &ap));
    ESP_ERROR_CHECK(esp_wifi_start());
    httpd_handle_t server = start_server(true);
    ESP_LOGI("lamp", "Setup: %s http://192.168.4.1/", ap.ap.ssid);
    if (!retry) {
        vTaskDelay(portMAX_DELAY);
    }
    vTaskDelay(pdMS_TO_TICKS(300000));
    ESP_ERROR_CHECK(httpd_stop(server));
    ESP_ERROR_CHECK(esp_wifi_stop());
}

void network_start(void)
{
    ESP_ERROR_CHECK(nvs_flash_init());
    ESP_ERROR_CHECK(nvs_open("lamp", NVS_READWRITE, &storage));
    credentials_t saved = {0};
    size_t size = sizeof(saved);
    esp_err_t result = nvs_get_blob(storage, "wifi", &saved, &size);
    if (result != ESP_ERR_NVS_NOT_FOUND) {
        ESP_ERROR_CHECK(result);
    }
    events = xEventGroupCreate();
    ESP_ERROR_CHECK(events ? ESP_OK : ESP_ERR_NO_MEM);
    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());
    ESP_ERROR_CHECK(esp_netif_create_default_wifi_sta() ? ESP_OK : ESP_ERR_NO_MEM);
    ESP_ERROR_CHECK(esp_netif_create_default_wifi_ap() ? ESP_OK : ESP_ERR_NO_MEM);
    wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();
    cfg.nvs_enable = 0;
    ESP_ERROR_CHECK(esp_wifi_init(&cfg));
    ESP_ERROR_CHECK(esp_wifi_set_storage(WIFI_STORAGE_RAM));
    ESP_ERROR_CHECK(esp_event_handler_register(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED, wifi_event, NULL));
    ESP_ERROR_CHECK(esp_event_handler_register(IP_EVENT, IP_EVENT_STA_GOT_IP, wifi_event, NULL));
    start_mdns();
    wifi_config_t sta = {.sta.threshold.authmode = WIFI_AUTH_WPA2_PSK};
    memcpy(sta.sta.ssid, saved.ssid, sizeof(sta.sta.ssid));
    memcpy(sta.sta.password, saved.password, sizeof(sta.sta.password));
    esp_ota_img_states_t state;
    bool pending = esp_ota_get_state_partition(esp_ota_get_running_partition(), &state) == ESP_OK &&
                   state == ESP_OTA_IMG_PENDING_VERIFY;
    for (;;) {
        if (saved.ssid[0]) {
            xEventGroupClearBits(events, ONLINE | DISCONNECTED);
            ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
            ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_STA, &sta));
            ESP_ERROR_CHECK(esp_wifi_start());
            if (connect_station()) {
                update_init();
                httpd_handle_t server = start_server(false);
                if (pending) {
                    ESP_ERROR_CHECK(esp_ota_mark_app_valid_cancel_rollback());
                    pending = false;
                }
                do {
                    xEventGroupWaitBits(events, DISCONNECTED, pdFALSE, pdFALSE, portMAX_DELAY);
                } while (connect_station());
                ESP_ERROR_CHECK(httpd_stop(server));
            }
            ESP_ERROR_CHECK(esp_wifi_stop());
        }
        if (pending) {
            ESP_ERROR_CHECK(esp_ota_mark_app_invalid_rollback_and_reboot());
        }
        setup_ap(saved.ssid[0] != 0);
    }
}
