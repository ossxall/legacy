#define _POSIX_C_SOURCE 200809L

#include <curl/curl.h>

#include <ctype.h>
#include <errno.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#define QUERY_URL "https://httpbin.org/post"

static volatile sig_atomic_t stop_requested = 0;
static struct termios original_terminal;
static bool terminal_changed = false;

static void handle_signal(int signal_number)
{
    (void)signal_number;
    stop_requested = 1;
}

static void restore_terminal(void)
{
    if (terminal_changed) {
        (void)tcsetattr(STDIN_FILENO, TCSAFLUSH, &original_terminal);
        terminal_changed = false;
    }
}

static size_t discard_response(char *data, size_t size, size_t count, void *user_data)
{
    (void)data;
    (void)user_data;
    return size * count;
}

static double elapsed_milliseconds(const struct timespec *start,
                                   const struct timespec *end)
{
    const double seconds = (double)(end->tv_sec - start->tv_sec);
    const double nanoseconds = (double)(end->tv_nsec - start->tv_nsec);
    return seconds * 1000.0 + nanoseconds / 1000000.0;
}

static double phase_milliseconds(double end_seconds, double start_seconds)
{
    return end_seconds > start_seconds
               ? (end_seconds - start_seconds) * 1000.0
               : 0.0;
}

static bool enable_raw_input(void)
{
    struct termios raw_terminal;

    if (!isatty(STDIN_FILENO)) {
        return true;
    }

    if (tcgetattr(STDIN_FILENO, &original_terminal) != 0) {
        perror("tcgetattr");
        return false;
    }

    raw_terminal = original_terminal;
    raw_terminal.c_lflag &= (tcflag_t)~(ICANON | ECHO);
    raw_terminal.c_cc[VMIN] = 1;
    raw_terminal.c_cc[VTIME] = 0;

    if (tcsetattr(STDIN_FILENO, TCSAFLUSH, &raw_terminal) != 0) {
        perror("tcsetattr");
        return false;
    }

    terminal_changed = true;
    return true;
}

int main(void)
{
    CURL *curl = NULL;
    struct curl_slist *headers = NULL;
    struct curl_slist *updated_headers = NULL;
    struct sigaction action;
    char error_buffer[CURL_ERROR_SIZE] = {0};
    unsigned long request_number = 0;
    int exit_code = EXIT_SUCCESS;
    CURLcode curl_status;

    if (curl_global_init(CURL_GLOBAL_DEFAULT) != CURLE_OK) {
        fprintf(stderr, "No se pudo inicializar libcurl.\n");
        return EXIT_FAILURE;
    }

    curl = curl_easy_init();
    if (curl == NULL) {
        fprintf(stderr, "No se pudo crear el manejador CURL.\n");
        curl_global_cleanup();
        return EXIT_FAILURE;
    }

    updated_headers = curl_slist_append(headers, "Content-Type: application/json");
    if (updated_headers == NULL) {
        fprintf(stderr, "No se pudieron crear las cabeceras HTTP.\n");
        exit_code = EXIT_FAILURE;
        goto cleanup;
    }
    headers = updated_headers;
    updated_headers = curl_slist_append(headers, "Expect:");
    if (updated_headers == NULL) {
        fprintf(stderr, "No se pudieron crear las cabeceras HTTP.\n");
        exit_code = EXIT_FAILURE;
        goto cleanup;
    }
    headers = updated_headers;

    if (curl_easy_setopt(curl, CURLOPT_URL, QUERY_URL) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_POST, 1L) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_HTTPHEADER, headers) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_WRITEFUNCTION, discard_response) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_ERRORBUFFER, error_buffer) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_CONNECTTIMEOUT, 5L) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_TIMEOUT, 15L) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_NOSIGNAL, 1L) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_TCP_KEEPALIVE, 1L) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_1_1) != CURLE_OK ||
        curl_easy_setopt(curl, CURLOPT_USERAGENT, "legacy-query/1.0") != CURLE_OK) {
        fprintf(stderr, "No se pudieron configurar las opciones de libcurl.\n");
        exit_code = EXIT_FAILURE;
        goto cleanup;
    }

    memset(&action, 0, sizeof(action));
    action.sa_handler = handle_signal;
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGINT, &action, NULL) != 0 ||
        sigaction(SIGTERM, &action, NULL) != 0) {
        perror("sigaction");
        exit_code = EXIT_FAILURE;
        goto cleanup;
    }

    if (!enable_raw_input()) {
        exit_code = EXIT_FAILURE;
        goto cleanup;
    }

    puts("Pulsa B o S para enviar POST a " QUERY_URL
         ". Las demás teclas se ignoran; pulsa Esc para salir.");
    fflush(stdout);

    while (!stop_requested) {
        unsigned char key;
        ssize_t bytes_read = read(STDIN_FILENO, &key, sizeof(key));

        if (bytes_read < 0 && errno == EINTR) {
            continue;
        }
        if (bytes_read < 0) {
            perror("read");
            exit_code = EXIT_FAILURE;
            break;
        }
        if (bytes_read == 0) {
            break;
        }
        if (key == 0x1B) {
            break;
        }

        const char signal = (char)toupper((unsigned char)key);
        if (signal != 'B' && signal != 'S') {
            continue;
        }

        char payload[32];
        const int payload_length =
            snprintf(payload, sizeof(payload), "{\"key\":\"%c\"}", signal);
        if (payload_length < 0 || (size_t)payload_length >= sizeof(payload)) {
            fprintf(stderr, "No se pudo crear el cuerpo de la petición.\n");
            exit_code = EXIT_FAILURE;
            break;
        }

        if (curl_easy_setopt(curl, CURLOPT_POSTFIELDS, payload) != CURLE_OK ||
            curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE, (long)payload_length) != CURLE_OK) {
            fprintf(stderr, "No se pudo configurar el cuerpo de la petición.\n");
            exit_code = EXIT_FAILURE;
            break;
        }

        struct timespec start;
        struct timespec end;
        if (clock_gettime(CLOCK_MONOTONIC, &start) != 0) {
            perror("clock_gettime");
            exit_code = EXIT_FAILURE;
            break;
        }

        error_buffer[0] = '\0';
        curl_status = curl_easy_perform(curl);

        if (clock_gettime(CLOCK_MONOTONIC, &end) != 0) {
            perror("clock_gettime");
            exit_code = EXIT_FAILURE;
            break;
        }

        long response_code = 0;
        long new_connections = 0;
        double name_lookup_seconds = 0.0;
        double connect_seconds = 0.0;
        double appconnect_seconds = 0.0;
        double pretransfer_seconds = 0.0;
        double starttransfer_seconds = 0.0;
        double total_seconds = 0.0;
        (void)curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &response_code);
        (void)curl_easy_getinfo(curl, CURLINFO_NUM_CONNECTS, &new_connections);
        (void)curl_easy_getinfo(curl, CURLINFO_NAMELOOKUP_TIME, &name_lookup_seconds);
        (void)curl_easy_getinfo(curl, CURLINFO_CONNECT_TIME, &connect_seconds);
        (void)curl_easy_getinfo(curl, CURLINFO_APPCONNECT_TIME, &appconnect_seconds);
        (void)curl_easy_getinfo(curl, CURLINFO_PRETRANSFER_TIME, &pretransfer_seconds);
        (void)curl_easy_getinfo(curl, CURLINFO_STARTTRANSFER_TIME, &starttransfer_seconds);
        (void)curl_easy_getinfo(curl, CURLINFO_TOTAL_TIME, &total_seconds);

        const double connection_ready_seconds =
            appconnect_seconds > connect_seconds ? appconnect_seconds : connect_seconds;

        ++request_number;
        printf("[%lu] señal=%c HTTP=%ld duración=%.3f ms "
               "dns=%.3f ms tcp=%.3f ms tls=%.3f ms preparación=%.3f ms "
               "espera_primer_byte=%.3f ms descarga=%.3f ms conexiones_nuevas=%ld",
               request_number,
               signal,
               response_code,
               elapsed_milliseconds(&start, &end),
               name_lookup_seconds * 1000.0,
               phase_milliseconds(connect_seconds, name_lookup_seconds),
               phase_milliseconds(appconnect_seconds, connect_seconds),
               phase_milliseconds(pretransfer_seconds, connection_ready_seconds),
               phase_milliseconds(starttransfer_seconds, pretransfer_seconds),
               phase_milliseconds(total_seconds, starttransfer_seconds),
               new_connections);

        if (curl_status != CURLE_OK) {
            const char *message = error_buffer[0] != '\0'
                                      ? error_buffer
                                      : curl_easy_strerror(curl_status);
            printf(" error=%s", message);
        }

        putchar('\n');
        fflush(stdout);
    }

cleanup:
    restore_terminal();
    curl_slist_free_all(headers);
    curl_easy_cleanup(curl);
    curl_global_cleanup();
    return exit_code;
}
