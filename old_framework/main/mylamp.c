#include <stdlib.h>
#include <string.h>
#include "driver/gpio.h"
#include "driver/ledc.h"
#include "esp_log.h"
#include "lamp.h"

static const gpio_num_t pins[] = {GPIO_NUM_0, GPIO_NUM_1};
enum { MAX_DUTY = 128 };

static esp_err_t set_light(unsigned brightness, unsigned warmth)
{
    static unsigned previous[2];
    unsigned total = (brightness * MAX_DUTY + 50) / 100;
    unsigned warm = (total * warmth + 50) / 100;
    unsigned next[] = {total - warm, warm};
    // Reduce the outgoing channel before increasing the other one.
    int first = next[0] <= previous[0] ? 0 : 1;
    for (int i = 0; i < 2; ++i) {
        int ch = first ^ i;
        esp_err_t err = ledc_set_duty_and_update(LEDC_LOW_SPEED_MODE, ch, next[ch], 0);
        if (err != ESP_OK) {
            return err;
        }
        previous[ch] = next[ch];
    }
    return ESP_OK;
}

esp_err_t lamp_control(httpd_req_t *req)
{
    char values[8];
    if (httpd_req_get_hdr_value_str(req, "X-Lamp", values, sizeof(values)) != ESP_OK ||
        strlen(values) != 7 || values[3] != ',' || strspn(values, "0123456789") != 3 ||
        strspn(values + 4, "0123456789") != 3) {
        return httpd_resp_send_err(req, HTTPD_400_BAD_REQUEST, "Expected 000,000");
    }
    values[3] = 0;
    unsigned brightness = atoi(values);
    unsigned warmth = atoi(values + 4);
    if (brightness > 100 || warmth > 100) {
        return httpd_resp_send_err(req, HTTPD_400_BAD_REQUEST, "Use percentages");
    }
    if (set_light(brightness, warmth) != ESP_OK) {
        return httpd_resp_send_500(req);
    }
    return httpd_resp_sendstr(req, brightness ? "Light on" : "Light off");
}

void app_main(void)
{
    const ledc_timer_config_t timer = {
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .timer_num = LEDC_TIMER_0,
        .duty_resolution = LEDC_TIMER_10_BIT,
        .freq_hz = 5000,
        .clk_cfg = LEDC_AUTO_CLK,
    };
    ESP_ERROR_CHECK(ledc_timer_config(&timer));
    for (int i = 0; i < 2; ++i) {
        const ledc_channel_config_t channel = {
            .gpio_num = pins[i], .speed_mode = LEDC_LOW_SPEED_MODE,
            .channel = i, .timer_sel = LEDC_TIMER_0, .duty = 0,
        };
        ESP_ERROR_CHECK(ledc_channel_config(&channel));
        ESP_ERROR_CHECK(gpio_input_enable(pins[i]));
        ESP_ERROR_CHECK(gpio_get_level(pins[i]) ? ESP_ERR_INVALID_STATE : ESP_OK);
    }
    ESP_ERROR_CHECK(ledc_fade_func_install(0));
    ESP_LOGI("lamp", "Outputs off");
    network_start();
}
