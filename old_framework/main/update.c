#include "lamp.h"
#include <stdio.h>
#include <string.h>
#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_partition.h"
#include "esp_random.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "nvs.h"

#if !CONFIG_SECURE_SIGNED_ON_UPDATE || !CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE
#error "Build with signed updates and rollback enabled using the device defaults"
#endif

static char token[33];

void update_init(void)
{
    nvs_handle_t storage;
    ESP_ERROR_CHECK(nvs_open("lamp", NVS_READWRITE, &storage));
    size_t length = sizeof(token);
    esp_err_t err = nvs_get_str(storage, "ota_token", token, &length);
    if (err == ESP_ERR_NVS_NOT_FOUND) {
        snprintf(token, sizeof(token), "%08lx%08lx%08lx%08lx", (unsigned long)esp_random(),
                 (unsigned long)esp_random(), (unsigned long)esp_random(), (unsigned long)esp_random());
        ESP_ERROR_CHECK(nvs_set_str(storage, "ota_token", token));
        ESP_ERROR_CHECK(nvs_commit(storage));
    } else {
        ESP_ERROR_CHECK(err);
        ESP_ERROR_CHECK(length == sizeof(token) ? ESP_OK : ESP_ERR_INVALID_SIZE);
    }
    nvs_close(storage);
    ESP_LOGI("ota", "Device update token: %s", token);
}

void restart_after_reply(httpd_req_t *req, const char *message)
{
    if (httpd_resp_sendstr(req, message) != ESP_OK) {
        ESP_LOGW("lamp", "Client disconnected before restart");
    }
    vTaskDelay(pdMS_TO_TICKS(500));
    esp_restart();
}

esp_err_t update_firmware(httpd_req_t *req)
{
    char supplied[sizeof(token)];
    if (httpd_req_get_hdr_value_str(req, "X-Update-Token", supplied, sizeof(supplied)) != ESP_OK ||
        strcmp(supplied, token) != 0) {
        httpd_resp_send_err(req, HTTPD_403_FORBIDDEN, "Invalid update token");
        return ESP_FAIL;
    }
    const esp_partition_t *slot = esp_ota_get_next_update_partition(NULL);
    size_t left = req->content_len;
    if (!slot || !left || left > slot->size) {
        httpd_resp_send_err(req, HTTPD_400_BAD_REQUEST, "Invalid firmware size");
        return ESP_FAIL;
    }
    esp_ota_handle_t handle;
    esp_err_t err = esp_ota_begin(slot, OTA_WITH_SEQUENTIAL_WRITES, &handle);
    if (err == ESP_OK) {
        char chunk[1024];
        int64_t deadline = esp_timer_get_time() + 120000000;
        while (left) {
            int n = httpd_req_recv(req, chunk, left < sizeof(chunk) ? left : sizeof(chunk));
            if (n <= 0 || esp_timer_get_time() > deadline) {
                err = ESP_ERR_TIMEOUT;
                break;
            }
            err = esp_ota_write(handle, chunk, n);
            if (err != ESP_OK) {
                break;
            }
            left -= n;
        }
        if (err != ESP_OK) {
            ESP_ERROR_CHECK_WITHOUT_ABORT(esp_ota_abort(handle));
        } else {
            err = esp_ota_end(handle);
        }
    }
    if (err == ESP_OK) {
        err = esp_ota_set_boot_partition(slot);
    }
    if (err != ESP_OK) {
        ESP_LOGE("ota", "Update failed: %s", esp_err_to_name(err));
        httpd_resp_send_err(req, HTTPD_400_BAD_REQUEST, "Firmware rejected");
        return ESP_FAIL;
    }
    restart_after_reply(req, "Verified. Restarting.");
    return ESP_OK;
}
