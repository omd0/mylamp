#pragma once
#include "esp_http_server.h"

void network_start(void);
void update_init(void);
esp_err_t lamp_control(httpd_req_t *req);
esp_err_t update_firmware(httpd_req_t *req);
void restart_after_reply(httpd_req_t *req, const char *message);
