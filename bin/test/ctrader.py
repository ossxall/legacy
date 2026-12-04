
import os

from twisted.internet import reactor
from ctrader_open_api import Client, Protobuf, TcpProtocol, EndPoints

from ctrader_open_api.messages.OpenApiMessages_pb2 import (
    ProtoOAApplicationAuthReq,
    ProtoOAAccountAuthReq,
    ProtoOASymbolsListReq,
)
from dotenv import load_dotenv

# Cargar variables desde .env
load_dotenv()

CLIENT_ID = os.getenv("CTRADER_CLIENT_ID")
CLIENT_SECRET = os.getenv("CTRADER_CLIENT_SECRET")
ACCESS_TOKEN = os.getenv("CTRADER_ACCESS_TOKEN")

ACCOUNT_ID = int(os.getenv("CTRADER_ACCOUNT_ID", "0"))

# Validar credenciales
required = {
    "CTRADER_CLIENT_ID": CLIENT_ID,
    "CTRADER_CLIENT_SECRET": CLIENT_SECRET,
    "CTRADER_ACCESS_TOKEN": ACCESS_TOKEN,
    "CTRADER_ACCOUNT_ID": ACCOUNT_ID,
}

missing = [key for key, value in required.items() if not value]

if missing:
    raise ValueError(
        f"Faltan variables en .env: {', '.join(missing)}"
    )


# Conexión DEMO
client = Client(
    EndPoints.PROTOBUF_DEMO_HOST,
    EndPoints.PROTOBUF_PORT,
    TcpProtocol
)


def on_error(failure):
    print("ERROR:", failure)
    reactor.stop()


def request_symbols():
    print("Solicitando lista de símbolos...")

    request = ProtoOASymbolsListReq()
    request.ctidTraderAccountId = ACCOUNT_ID
    request.includeArchivedSymbols = False

    deferred = client.send(request)
    deferred.addErrback(on_error)



def on_message_received(client, message):
    response = Protobuf.extract(message)

    print(
        "Mensaje recibido:",
        response.__class__.__name__
    )

    print(response)

    if response.__class__.__name__ == "ProtoOAApplicationAuthRes":

        print("Aplicación autenticada correctamente")

        request = ProtoOAAccountAuthReq()
        request.ctidTraderAccountId = ACCOUNT_ID
        request.accessToken = ACCESS_TOKEN

        client.send(request).addErrback(on_error)

    elif response.__class__.__name__ == "ProtoOAAccountAuthRes":

        print("Cuenta autenticada correctamente")

        request = ProtoOASymbolsListReq()
        request.ctidTraderAccountId = ACCOUNT_ID
        request.includeArchivedSymbols = False

        client.send(request).addErrback(on_error)

    elif response.__class__.__name__ == "ProtoOASymbolsListRes":

        print("\n========== SYMBOLS ==========")

        for symbol in response.symbol:
            print(
                f"{symbol.symbolId} - {symbol.symbolName}"
            )

        print("Total:", len(response.symbol))

        reactor.stop()

    elif response.__class__.__name__ == "ProtoOAErrorRes":
        print("ERROR API:", response)
        reactor.stop()



def connected(client):
    print("Conectado al servidor DEMO")

    request = ProtoOAApplicationAuthReq()
    request.clientId = CLIENT_ID
    request.clientSecret = CLIENT_SECRET

    deferred = client.send(request)
    deferred.addErrback(on_error)


def disconnected(client, reason):
    print("Desconectado:", reason)


client.setConnectedCallback(connected)
client.setDisconnectedCallback(disconnected)
client.setMessageReceivedCallback(on_message_received)

print("Conectando a cTrader DEMO...")

client.startService()
reactor.run()
