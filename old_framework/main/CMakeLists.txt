idf_component_register(SRCS "mylamp.c" "network.c" "update.c"
                       PRIV_REQUIRES esp_driver_ledc esp_driver_gpio esp_wifi esp_netif
                                     esp_event esp_http_server nvs_flash app_update esp_timer mdns)
