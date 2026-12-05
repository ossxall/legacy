# Query

Programa C interactivo que permanece ejecutándose, envía un `POST` a
`https://httpbin.org/post` al pulsar `B` o `S` y reutiliza el mismo manejador
`CURL*` para que libcurl pueda mantener y reutilizar la conexión. Solo las
teclas `B` y `S` (mayúsculas o minúsculas) envían una petición; las demás se
ignoran. Pulsa `Esc` para salir; `Ctrl+C` también detiene el programa.

La petición envía la letra normalizada a mayúscula como JSON, por ejemplo
`{"key":"B"}`. La consola muestra la señal, el estado HTTP, la duración total del
`curl_easy_perform` en milisegundos, el desglose de tiempos de libcurl y cuántas
conexiones nuevas abrió libcurl para esa petición (`0` normalmente indica que
reutilizó una conexión existente).

El desglose muestra DNS, conexión TCP, TLS, preparación antes de enviar, espera
hasta el primer byte de respuesta y descarga del resto de la respuesta. Son
duraciones por fase en milisegundos, no acumulados. Si se reutiliza una conexión,
DNS, TCP y TLS normalmente aparecerán como `0`; en ese caso, `espera_primer_byte`
incluye el envío de la petición y el tiempo del servidor hasta responder.

## Instalar y ejecutar

En Debian/Ubuntu, instala las dependencias y compila el programa con:

```sh
bash bin/query/install.sh
```

El script usa `sudo` para instalar paquetes si no se ejecuta como root. Después:

```sh
./bin/query/query
```

Para borrar el binario generado:

```sh
make -C bin/query clean
```
